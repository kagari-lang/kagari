//! Relocatable output using the same scalar lowering as JIT.
use crate::{
    CraneliftBackend,
    compact::{self, CompactScalarEmitter},
    internal_error,
};
use cranelift_module::{FuncId, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kagari_codegen::{diagnostic::BackendCompileError, object::NativeObjectProduct};
use kagari_exec::{ids::FunctionRef, native::ExecutableFunctionArtifact, native_bundle::TARGET};

impl CraneliftBackend {
    /// Emit baseline Windows x64 object code for one projected Compact scalar body.
    /// Use `for_aot` and project the exact verified function into the receiver;
    /// the callback returns the final return word PC and optional scalar slot.
    /// The object contains a symbolic entry and no build-process helper addresses.
    pub fn emit_compact_object(
        &self,
        function: FunctionRef,
        project: impl FnOnce(
            &mut CompactScalarEmitter<'_, '_>,
        ) -> Result<(usize, Option<u32>), BackendCompileError>,
    ) -> Result<NativeObjectProduct, BackendCompileError> {
        let target = &self.configuration.target;
        if target.triple != TARGET || target.pointer_width != 64 || target.features != ["sse2"] {
            return Err(BackendCompileError::unsupported(
                "Compact AOT requires for_aot baseline Windows x64 configuration",
            ));
        }
        emit_object(self, |module| {
            compact::lower(module, self, function, project)
        })
    }
}

fn emit_object(
    backend: &CraneliftBackend,
    lower: impl FnOnce(
        &mut ObjectModule,
    ) -> Result<(FuncId, ExecutableFunctionArtifact), BackendCompileError>,
) -> Result<NativeObjectProduct, BackendCompileError> {
    let builder = ObjectBuilder::new(backend.isa.clone(), "kagari", default_libcall_names())
        .map_err(|error| internal_error(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let (_, artifact) = lower(&mut module)?;
    let bytes = module
        .finish()
        .emit()
        .map_err(|error| internal_error(error.to_string()))?;
    Ok(NativeObjectProduct { artifact, bytes })
}
