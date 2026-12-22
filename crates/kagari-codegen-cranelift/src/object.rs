//! Relocatable Compact output using the shared native entry ABI.

#[cfg(all(
    test,
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
mod tests;

use crate::{CraneliftBackend, internal_error, jit::compact::lower};
use cranelift_codegen::{CompiledCode, ir::Function};
use cranelift_module::{
    DataDescription, FuncId, Linkage, Module, ModuleReloc, default_libcall_names,
};
use cranelift_object::{ObjectBuilder, ObjectModule, ObjectProduct};
use kagari_base::{cancellation::CancellationToken, observe, parallel::try_for_each_ordered};
use kagari_codegen::{
    compact::{check_cancel, graph::Graph},
    diagnostic::BackendCompileError,
    object::{NativeObjectProduct, ObjectBody},
};
use kagari_exec::{
    jit::JitBody,
    native_bundle::{MAX_PE_IMAGE_BYTES, RELOADABLE_ROW_BYTES, RELOADABLE_TABLE, TARGET, symbol},
};
use std::num::NonZeroUsize;

impl CraneliftBackend {
    /// Emit a baseline Windows x64 relocatable object from verified projections.
    /// Consumes each present body for its exact Compact function index.
    /// At most `jobs` workers, including the caller, can lower functions at once.
    /// `dependent` lists sorted body indices whose installed primitives are
    /// guaranteed by the entry table's Core flags. Ordinary calls in
    /// these bodies remain rebindable.
    /// Use `for_aot`; all Runtime services are reached through the invocation context.
    pub fn emit_compact_object(
        &self,
        bodies: Vec<Option<JitBody>>,
        jobs: NonZeroUsize,
        dependent: &[usize],
        cancel: &CancellationToken,
    ) -> Result<NativeObjectProduct, BackendCompileError> {
        let (object, bodies) = self.compile_object(bodies, jobs, dependent, cancel)?;
        let bytes = object.emit().map_err(|e| internal_error(e.to_string()))?;
        check_cancel(cancel)?;
        Ok(NativeObjectProduct { bytes, bodies })
    }

    fn compile_object(
        &self,
        bodies: Vec<Option<JitBody>>,
        jobs: NonZeroUsize,
        dependent: &[usize],
        cancel: &CancellationToken,
    ) -> Result<(ObjectProduct, Vec<Option<ObjectBody>>), BackendCompileError> {
        check_cancel(cancel)?;
        let target = &self.configuration.target;
        if target.triple != TARGET || target.pointer_width != 64 || target.features != ["sse2"] {
            return Err(BackendCompileError::unsupported(
                "Compact AOT requires for_aot baseline Windows x64 configuration",
            ));
        }
        let bodies = Graph::object_bodies(bodies, cancel)?;
        let mut module = self.object_module()?;
        let mut entries = Vec::with_capacity(bodies.len());
        let mut table = DataDescription::new();
        let mut bytes = vec![0; 8];
        let mut dependent = dependent.iter().copied().peekable();
        let tasks = bodies.enumerate().map(|(index, body)| {
            let installed = dependent.next_if_eq(&index).is_some();
            (index, body, installed)
        });
        let workers = try_for_each_ordered(
            jobs,
            tasks,
            |scratch: &mut Option<ObjectModule>, (index, body, installed)| {
                check_cancel(cancel)?;
                let Some((body, has_polls)) = body else {
                    return Ok(None);
                };
                let index = u32::try_from(index)
                    .map_err(|_| internal_error("Compact function index exceeds u32"))?;
                // Workers only borrow target configuration and signatures.
                // The single output module owns all exported symbols.
                let scratch = match scratch {
                    Some(module) => module,
                    None => scratch.insert(self.object_module()?),
                };
                let (function, code, metadata) =
                    lower::compile_object_body(scratch, installed, &body, has_polls, cancel)?;
                Ok(Some((index, installed, function, code, metadata)))
            },
            |compiled| -> Result<(), BackendCompileError> {
                check_cancel(cancel)?;
                let entry = if let Some((index, installed, function, code, metadata)) = compiled {
                    let id = publish(&mut module, index, &function, &code)?;
                    // Only selected bodies get rows. The PE bound also keeps
                    // each relocation offset representable as a u32.
                    if bytes.len() > MAX_PE_IMAGE_BYTES as usize - RELOADABLE_ROW_BYTES {
                        return Err(internal_error("native entry table exceeds PE image size"));
                    }
                    bytes
                        .try_reserve(RELOADABLE_ROW_BYTES)
                        .map_err(|e| internal_error(e.to_string()))?;
                    bytes.extend(index.to_le_bytes());
                    bytes.extend(u32::from(installed).to_le_bytes());
                    let reference = module.declare_func_in_data(id, &mut table);
                    table.write_function_addr(bytes.len() as u32, reference);
                    bytes.extend([0; 8]);
                    Some(metadata)
                } else {
                    None
                };
                entries.push(entry);
                Ok(())
            },
        );
        check_cancel(cancel)?;
        observe::peak("aot.workers", workers?);
        let count = (bytes.len() - 8) / RELOADABLE_ROW_BYTES;
        bytes[..8].copy_from_slice(&(count as u64).to_le_bytes());
        table.define(bytes.into_boxed_slice());
        table.set_align(8);
        let directory = module
            .declare_data(RELOADABLE_TABLE, Linkage::Export, false, false)
            .map_err(|e| internal_error(e.to_string()))?;
        module
            .define_data(directory, &table)
            .map_err(|e| internal_error(e.to_string()))?;
        check_cancel(cancel)?;
        Ok((module.finish(), entries))
    }

    fn object_module(&self) -> Result<ObjectModule, BackendCompileError> {
        let builder = ObjectBuilder::new(self.isa.clone(), "kagari", default_libcall_names())
            .map_err(|e| internal_error(e.to_string()))?;
        Ok(ObjectModule::new(builder))
    }
}

// Mirror cranelift-object's define_function after compilation. External
// relocations were rejected before handoff. Local labels use the final ID.
// Baseline Win64 objects do not request DWARF unwind sections.
fn publish(
    module: &mut ObjectModule,
    index: u32,
    function: &Function,
    code: &CompiledCode,
) -> Result<FuncId, BackendCompileError> {
    let id = module
        .declare_function(&symbol(index), Linkage::Export, &function.signature)
        .map_err(|e| internal_error(format!("declare Compact native body: {e}")))?;
    let buffer = &code.buffer;
    let relocs = buffer
        .relocs()
        .iter()
        .map(|reloc| ModuleReloc::from_mach_reloc(reloc, function, id))
        .collect::<Vec<_>>();
    module
        .define_function_bytes(id, u64::from(buffer.min_alignment), buffer.data(), &relocs)
        .map_err(|e| internal_error(format!("define Compact native body: {e}")))?;
    Ok(id)
}
