//! Relocatable Compact output using the shared native entry ABI.

#[cfg(all(
    test,
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
mod tests;

use crate::{CraneliftBackend, internal_error, jit::compact::lower};
use cranelift_module::default_libcall_names;
use cranelift_object::{ObjectBuilder, ObjectModule, ObjectProduct};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::check_cancel,
    compact::graph::{Binding, Graph, OptConfig},
    diagnostic::BackendCompileError,
    object::{NativeObjectProduct, ObjectBody},
};
use kagari_exec::{
    jit::JitBody,
    native_bundle::{TARGET, symbol},
};

impl CraneliftBackend {
    /// Emit a baseline Windows x64 relocatable object from verified projections.
    /// Each present body defines the export for its exact Compact function index.
    /// `dependent` lists sorted body indices whose installed primitives are
    /// guaranteed by the publisher's guarded exports. Ordinary calls in
    /// these bodies remain rebindable.
    /// Use `for_aot`; all Runtime services are reached through the invocation context.
    pub fn emit_compact_object(
        &self,
        bodies: &[Option<JitBody>],
        dependent: &[usize],
        cancel: &CancellationToken,
    ) -> Result<NativeObjectProduct, BackendCompileError> {
        let (object, bodies) = self.compile_object(bodies, dependent, cancel)?;
        let bytes = object.emit().map_err(|e| internal_error(e.to_string()))?;
        check_cancel(cancel)?;
        Ok(NativeObjectProduct { bytes, bodies })
    }

    fn compile_object(
        &self,
        bodies: &[Option<JitBody>],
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
        let graph = Graph::optimized(bodies, OptConfig::default(), Binding::Rebindable, cancel)?;
        graph.require_all()?;
        let bodies = graph.bodies();
        let builder = ObjectBuilder::new(self.isa.clone(), "kagari", default_libcall_names())
            .map_err(|e| internal_error(e.to_string()))?;
        let mut module = ObjectModule::new(builder);
        let mut entries = Vec::with_capacity(bodies.len());
        let mut dependent = dependent.iter().copied().peekable();
        for (index, body) in bodies.iter().enumerate() {
            check_cancel(cancel)?;
            let entry = if let Some(body) = body {
                let installed = dependent.next_if_eq(&index).is_some();
                let index = u32::try_from(index)
                    .map_err(|_| internal_error("Compact function index exceeds u32"))?;
                let (_, metadata) =
                    lower::define(&mut module, Some(&symbol(index)), installed, body, cancel)?;
                Some(metadata)
            } else {
                None
            };
            entries.push(entry);
        }
        check_cancel(cancel)?;
        Ok((module.finish(), entries))
    }
}
