//! Engine configuration and installation through the public SDK.
//! Status calls accept a null `out_err`; all other output slots are required.

#[cfg(feature = "source")]
use crate::abi::text;
use crate::{
    abi::{
        self, Failure, KagariCancel, KagariError, KagariSlice, KagariStatus, Result, bytes, free,
        guard, owned, read, required, run, slice, token,
    },
    program::KagariSharedProgram,
    provider::KagariModuleBuilder,
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::JitMode;
#[cfg(feature = "stdlib")]
use kagari::StdModule;
use kagari::{ArtifactInput, Engine, EngineBuilder, Error, RuntimeLimits};

pub const KAGARI_JIT_OFF: u32 = 0;
pub const KAGARI_JIT_EAGER: u32 = 1;
pub const KAGARI_JIT_TIERED: u32 = 2;

pub const KAGARI_STD_COLLECTIONS: u32 = 1 << 0;
pub const KAGARI_STD_MATH: u32 = 1 << 1;
pub const KAGARI_STD_RANDOM: u32 = 1 << 2;
pub const KAGARI_STD_JSON: u32 = 1 << 3;
pub const KAGARI_STD_IO: u32 = 1 << 4;
pub const KAGARI_STD_DEBUG: u32 = 1 << 5;
pub const KAGARI_STD_ALL: u32 = KAGARI_STD_COLLECTIONS
    | KAGARI_STD_MATH
    | KAGARI_STD_RANDOM
    | KAGARI_STD_JSON
    | KAGARI_STD_IO
    | KAGARI_STD_DEBUG;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KagariRuntimeLimits {
    pub max_stack_bytes: usize,
    pub max_heap_bytes: usize,
}

impl From<KagariRuntimeLimits> for RuntimeLimits {
    fn from(limits: KagariRuntimeLimits) -> Self {
        Self {
            max_stack_bytes: limits.max_stack_bytes,
            max_heap_bytes: limits.max_heap_bytes,
        }
    }
}

pub struct KagariEngine(Engine);

pub struct KagariEngineBuilder {
    inner: Option<EngineBuilder>,
    // The SDK has no inverse setters. Apply the final choices only at build time.
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    jit: Option<JitMode>,
    std_mask: u32,
    require_patch_support: bool,
}

impl KagariEngineBuilder {
    fn take(&mut self) -> Result<EngineBuilder> {
        self.inner
            .take()
            .ok_or_else(|| Failure::new(abi::KAGARI_ERR_INVALID_STATE, "engine builder consumed"))
    }

    fn build(mut self) -> Result<Engine> {
        let mut builder = self.take()?;
        if self.require_patch_support {
            builder = builder.require_patch_support();
        }
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        if let Some(mode) = self.jit {
            builder = builder.with_jit(mode);
        }
        #[cfg(feature = "stdlib")]
        if self.std_mask != 0 {
            let groups = [
                (KAGARI_STD_COLLECTIONS, StdModule::Collections),
                (KAGARI_STD_MATH, StdModule::Math),
                (KAGARI_STD_RANDOM, StdModule::Random),
                (KAGARI_STD_JSON, StdModule::Json),
                (KAGARI_STD_IO, StdModule::Io),
                (KAGARI_STD_DEBUG, StdModule::Debug),
            ];
            builder = builder.with_std_modules(
                groups
                    .into_iter()
                    .filter_map(|(bit, module)| (self.std_mask & bit != 0).then_some(module)),
            );
        }
        Ok(builder.build()?)
    }
}

unsafe fn builder_mut<'a>(b: *mut KagariEngineBuilder) -> Result<&'a mut KagariEngineBuilder> {
    // SAFETY: The caller grants exclusive access to the live builder for this operation.
    let builder = unsafe { b.as_mut() }.ok_or_else(|| Failure::invalid("null engine builder"))?;
    if builder.inner.is_none() {
        return Err(Failure::new(
            abi::KAGARI_ERR_INVALID_STATE,
            "engine builder consumed",
        ));
    }
    Ok(builder)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_new() -> *mut KagariEngineBuilder {
    guard(|| {
        owned(KagariEngineBuilder {
            inner: Some(Engine::builder()),
            #[cfg(all(feature = "jit", not(target_family = "wasm")))]
            jit: None,
            std_mask: 0,
            require_patch_support: false,
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_free(b: *mut KagariEngineBuilder) {
    // SAFETY: The caller transfers an unconsumed builder allocation or null.
    guard(|| unsafe { free(b) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_set_jit(
    b: *mut KagariEngineBuilder,
    jit_mode: u32,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The builder is exclusively borrowed for this setter.
        let builder = unsafe { builder_mut(b)? };
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        {
            builder.jit = match jit_mode {
                KAGARI_JIT_OFF => None,
                KAGARI_JIT_EAGER => Some(JitMode::Eager),
                KAGARI_JIT_TIERED => Some(JitMode::Tiered),
                _ => return Err(Failure::invalid("unknown JIT mode")),
            };
            Ok(())
        }
        #[cfg(not(all(feature = "jit", not(target_family = "wasm"))))]
        {
            let _ = builder;
            match jit_mode {
                KAGARI_JIT_OFF => Ok(()),
                KAGARI_JIT_EAGER | KAGARI_JIT_TIERED => Err(Failure::new(
                    abi::KAGARI_ERR_UNSUPPORTED,
                    "JIT is unavailable",
                )),
                _ => Err(Failure::invalid("unknown JIT mode")),
            }
        }
    })
}

/// Replace the selected Std groups. Zero clears any previous selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_enable_std(
    b: *mut KagariEngineBuilder,
    std_mask: u32,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The builder is exclusively borrowed for this setter.
        let builder = unsafe { builder_mut(b)? };
        if std_mask & !KAGARI_STD_ALL != 0 {
            return Err(Failure::invalid("unknown Std module mask bits"));
        }
        if std_mask != 0 && !cfg!(feature = "stdlib") {
            return Err(Failure::new(
                abi::KAGARI_ERR_UNSUPPORTED,
                "Std modules are unavailable",
            ));
        }
        builder.std_mask = std_mask;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_set_limits(
    b: *mut KagariEngineBuilder,
    limits: *const KagariRuntimeLimits,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The caller grants exclusive builder access and a separate readable limits record.
        let (builder, limits) = unsafe { (builder_mut(b)?, *read(limits)?) };
        builder.inner = Some(builder.take()?.with_runtime_limits(limits.into()));
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_require_patch_support(
    b: *mut KagariEngineBuilder,
    required: bool,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The builder is exclusively borrowed for this setter.
        unsafe { builder_mut(b)? }.require_patch_support = required;
        Ok(())
    })
}

/// Consumes the module even on error. Its providers live until the last installation user drops.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_builder_add_module(
    b: *mut KagariEngineBuilder,
    module: *mut KagariModuleBuilder,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        if module.is_null() {
            return Err(Failure::invalid("null module"));
        }
        // SAFETY: caller transfers a unique module and lends a separate live builder.
        let module = unsafe { Box::from_raw(module) }.0.build()?;
        let builder = unsafe { builder_mut(b)? };
        builder.inner = Some(builder.take()?.add_module(module)?);
        Ok(())
    })
}

/// Consumes `b` even if the required `out_engine` is null or installation fails.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_build(
    b: *mut KagariEngineBuilder,
    out_engine: *mut *mut KagariEngine,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: A non-null builder is an exclusively transferred allocation from `owned`.
        let builder = (!b.is_null()).then(|| unsafe { Box::from_raw(b) });
        // SAFETY: The caller supplies a separate writable output slot or null.
        let out = unsafe { required(out_engine)? };
        let builder = builder.ok_or_else(|| Failure::invalid("null engine builder"))?;
        *out = owned(KagariEngine(builder.build()?));
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_clone(engine: *const KagariEngine) -> *mut KagariEngine {
    guard(|| {
        // SAFETY: A non-null engine remains live for the duration of the clone.
        unsafe { engine.as_ref() }
            .map(|engine| owned(KagariEngine(engine.0.clone())))
            .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_free(engine: *mut KagariEngine) {
    // SAFETY: The caller transfers one owned engine handle or null.
    guard(|| unsafe { free(engine) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_load_bytes(
    engine: *const KagariEngine,
    kbc_or_kapp: KagariSlice,
    cancel: *const KagariCancel,
    out_program: *mut *mut KagariSharedProgram,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The required output is disjoint from the borrowed handles and artifact bytes.
        let (out, engine, artifact, cancel) = unsafe {
            (
                required(out_program)?,
                read(engine)?,
                bytes(kbc_or_kapp)?,
                token(cancel),
            )
        };
        *out = owned(KagariSharedProgram(
            engine.0.load_bytes_with_cancel(artifact, &cancel)?,
        ));
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_load_package(
    engine: *const KagariEngine,
    root_kbc: KagariSlice,
    companions: *const KagariSlice,
    companion_count: usize,
    cancel: *const KagariCancel,
    out_program: *mut *mut KagariSharedProgram,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The output is exclusive and all input records remain readable until return.
        let (out, engine, root, companions, cancel) = unsafe {
            (
                required(out_program)?,
                read(engine)?,
                bytes(root_kbc)?,
                slice(companions, companion_count)?,
                token(cancel),
            )
        };
        let mut dependencies = Vec::new();
        dependencies
            .try_reserve_exact(companions.len())
            .map_err(|_| Failure::invalid("companion list too large"))?;
        for &companion in companions {
            cancel.check().map_err(Error::from)?;
            // SAFETY: The caller retains the bytes of every companion throughout loading.
            dependencies.push(unsafe { bytes(companion)? });
        }
        let input = ArtifactInput::bytes(root).with_dependencies(&dependencies);
        *out = owned(KagariSharedProgram(
            engine.0.load_with_cancel(input, &cancel)?,
        ));
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_export_declarations(
    engine: *const KagariEngine,
    declarations_dir: KagariSlice,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        #[cfg(feature = "source")]
        {
            // SAFETY: The caller keeps the engine and directory bytes live through export.
            let (engine, dir) = unsafe { (read(engine)?, text(declarations_dir)?) };
            Ok(engine.0.export_declarations(dir)?)
        }
        #[cfg(not(feature = "source"))]
        {
            let _ = (engine, declarations_dir);
            Err(Failure::new(
                abi::KAGARI_ERR_UNSUPPORTED,
                "source support is disabled",
            ))
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_compile_source(
    engine: *const KagariEngine,
    source: KagariSlice,
    cancel: *const KagariCancel,
    out_program: *mut *mut KagariSharedProgram,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The required program output is writable and disjoint from the inputs.
        let out = unsafe { required(out_program)? };
        #[cfg(feature = "source")]
        {
            // SAFETY: The caller retains the handles and source bytes through compilation.
            let (engine, source, cancel) = unsafe { (read(engine)?, text(source)?, token(cancel)) };
            *out = owned(KagariSharedProgram(
                engine.0.compile_with_cancel(source, &cancel)?,
            ));
            Ok(())
        }
        #[cfg(not(feature = "source"))]
        {
            let _ = (engine, source, cancel, out);
            Err(Failure::new(
                abi::KAGARI_ERR_UNSUPPORTED,
                "source support is disabled",
            ))
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_engine_compile_file(
    engine: *const KagariEngine,
    file_path: KagariSlice,
    cancel: *const KagariCancel,
    out_program: *mut *mut KagariSharedProgram,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { abi::errors(out_err) }, || {
        // SAFETY: The required program output is writable and disjoint from the inputs.
        let out = unsafe { required(out_program)? };
        #[cfg(feature = "source")]
        {
            // SAFETY: The caller retains the handles and path bytes through compilation.
            let (engine, path, cancel) =
                unsafe { (read(engine)?, text(file_path)?, token(cancel)) };
            *out = owned(KagariSharedProgram(
                engine.0.compile_file_with_cancel(path, &cancel)?,
            ));
            Ok(())
        }
        #[cfg(not(feature = "source"))]
        {
            let _ = (engine, file_path, cancel, out);
            Err(Failure::new(
                abi::KAGARI_ERR_UNSUPPORTED,
                "source support is disabled",
            ))
        }
    })
}
