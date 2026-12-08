//! Relocatable output using the same scalar lowering as JIT.
use crate::{
    CraneliftBackend,
    compact::{self, CompactScalarEmitter},
    emit, internal_error,
};
use cranelift_module::{FuncId, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kagari_codegen::{
    BackendConfiguration, BackendFunctionInput,
    diagnostic::BackendCompileError,
    object::{NativeObjectProduct, ObjectBackend},
};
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

// SAFETY: shared lowering preserves checked scalar semantics and runtime polling.
// ObjectModule emits relocations; helper addresses are supplied only at invocation.
unsafe impl ObjectBackend for CraneliftBackend {
    fn configuration(&self) -> BackendConfiguration {
        self.configuration.clone()
    }

    fn emit_object(
        &mut self,
        input: BackendFunctionInput<'_>,
    ) -> Result<NativeObjectProduct, BackendCompileError> {
        emit_object(self, |module| {
            emit::lower(module, &self.configuration, input)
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
