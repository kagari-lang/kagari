//! Optional per-image Cranelift diagnostics. Compilation owns the exclusive
//! borrow until relocation and the last byte copy have both completed.
use cranelift_codegen::{Context, control::ControlPlane, ir::Signature, isa::TargetIsa};
use cranelift_jit::JITModule;
use cranelift_module::{
    DataDescription, DataId, FuncId, Linkage, Module, ModuleDeclarations, ModuleError, ModuleReloc,
    ModuleResult,
};
use kagari_exec::jit::JitBody;
use std::{
    env, fmt,
    fs::{self, OpenOptions},
    io::{self, Error, Write},
    path::PathBuf,
    process, slice,
    sync::atomic::{AtomicUsize, Ordering},
};

/// Intercept definitions in one module. Paths use compiler IDs, never source names.
pub struct Recording<'a> {
    module: &'a mut JITModule,
    dir: Option<PathBuf>,
    sizes: Vec<(FuncId, usize)>,
}

impl<'a> Recording<'a> {
    /// Save to a fresh image directory under KAGARI_JIT_DUMP if set.
    ///
    /// # Safety
    /// The memory provider must leave finalized code readable and immutable
    /// through this borrow. Cranelift's default system provider does so.
    pub unsafe fn new(module: &'a mut JITModule) -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = if let Some(root) = env::var_os("KAGARI_JIT_DUMP") {
            let i = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(root).join(format!("image-{}-{i}", process::id()));
            fs::create_dir_all(path.parent().expect("image root"))?;
            fs::create_dir(&path)?;
            writeln!(io::stderr(), "JIT dump {}", path.display())?;
            Some(path)
        } else {
            None
        };
        Ok(Self {
            module,
            dir,
            sizes: Vec::new(),
        })
    }

    pub(crate) fn body(
        &self,
        wire: usize,
        core: Option<FuncId>,
        entry: Option<FuncId>,
        general: Option<FuncId>,
        body: &JitBody,
        decisions: fmt::Arguments<'_>,
    ) -> io::Result<()> {
        if let Some(dir) = &self.dir {
            let id = core.or(entry).or(general).expect("emitted definition");
            fs::write(
                dir.join(format!("{id:?}.projected")),
                format!("wire {wire} entry {entry:?} general {general:?}\n{body:#?}\n{decisions}"),
            )?;
        }
        Ok(())
    }

    /// Relocate this module, then copy each original function extent exactly once.
    pub fn finalize_definitions(&mut self) -> Result<(), Box<ModuleError>> {
        self.module.finalize_definitions()?;
        if let Some(dir) = &self.dir {
            // Per-image perf map. Appending also covers incremental finalization.
            let mut map = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("perf.map"))
                .map_err(backend)?;
            for (id, size) in self.sizes.drain(..) {
                let ptr = self.module.get_finalized_function(id);
                // SAFETY: this exclusive borrow recorded the exact initialized
                // span of this FuncId. The provider remains readable until drop.
                // Never use the combined size of a core and its entry adapter.
                let bytes = unsafe { slice::from_raw_parts(ptr, size) };
                fs::write(dir.join(format!("{id:?}.bin")), bytes).map_err(backend)?;
                writeln!(map, "{:x} {size:x} {id:?}", ptr.addr()).map_err(backend)?;
            }
        }
        Ok(())
    }

    pub(crate) fn get_finalized_function(&self, id: FuncId) -> *const u8 {
        self.module.get_finalized_function(id)
    }
}

fn backend(error: io::Error) -> ModuleError {
    ModuleError::Backend(error.into())
}

impl Recording<'_> {
    pub(crate) fn record(
        &mut self,
        id: FuncId,
        ctx: &mut Context,
        define: impl FnOnce(&mut JITModule, &mut Context) -> Result<(), Box<ModuleError>>,
    ) -> Result<(), Box<ModuleError>> {
        let Some(dir) = &self.dir else {
            return define(self.module, ctx);
        };
        let path = dir.join(format!("{id:?}"));
        let name = self
            .module
            .declarations()
            .get_function_decl(id)
            .linkage_name(id);
        fs::write(
            path.with_extension("before"),
            format!("; {name:?}\n{}", ctx.func.display()),
        )
        .map_err(backend)?;
        ctx.set_disasm(true);
        define(self.module, ctx)?;
        let code = ctx.compiled_code().expect("defined function");
        let vcode = code
            .vcode
            .as_deref()
            .ok_or_else(|| backend(Error::other("Cranelift did not emit VCode")))?;
        fs::write(path.with_extension("after"), ctx.func.display().to_string()).map_err(backend)?;
        fs::write(path.with_extension("vcode"), vcode).map_err(backend)?;
        self.sizes.push((id, code.code_buffer().len()));
        Ok(())
    }
}

impl Module for Recording<'_> {
    fn define_function_with_control_plane(
        &mut self,
        id: FuncId,
        ctx: &mut Context,
        control: &mut ControlPlane,
    ) -> ModuleResult<()> {
        self.record(id, ctx, |module, ctx| {
            module
                .define_function_with_control_plane(id, ctx, control)
                .map_err(Box::new)
        })
        .map_err(|error| *error)
    }

    fn isa(&self) -> &dyn TargetIsa {
        self.module.isa()
    }

    fn declarations(&self) -> &ModuleDeclarations {
        self.module.declarations()
    }

    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        sig: &Signature,
    ) -> ModuleResult<FuncId> {
        self.module.declare_function(name, linkage, sig)
    }

    fn declare_anonymous_function(&mut self, sig: &Signature) -> ModuleResult<FuncId> {
        self.module.declare_anonymous_function(sig)
    }

    fn declare_data(
        &mut self,
        name: &str,
        linkage: Linkage,
        writable: bool,
        tls: bool,
    ) -> ModuleResult<DataId> {
        self.module.declare_data(name, linkage, writable, tls)
    }

    fn declare_anonymous_data(&mut self, writable: bool, tls: bool) -> ModuleResult<DataId> {
        self.module.declare_anonymous_data(writable, tls)
    }

    fn define_data(&mut self, id: DataId, data: &DataDescription) -> ModuleResult<()> {
        self.module.define_data(id, data)
    }

    fn define_function_bytes(
        &mut self,
        id: FuncId,
        alignment: u64,
        bytes: &[u8],
        relocs: &[ModuleReloc],
    ) -> ModuleResult<()> {
        self.module
            .define_function_bytes(id, alignment, bytes, relocs)
    }
}
