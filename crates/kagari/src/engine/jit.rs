use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{CallPolicy, project},
    verify::VerifiedCompactProgram,
};
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{ids::FunctionRef, jit::JitImage};
use kagari_runtime::compact::jit::{JitPreparation, JitPreparationError};

pub(super) struct CraneliftPreparation(pub(super) CraneliftBackend);

// SAFETY: Cranelift receives only facts projected from this exact verifier seal.
// The projection preserves program-wide body order, including unsupported bodies,
// and the returned image owns the executable code for this compilation.
unsafe impl JitPreparation for CraneliftPreparation {
    fn prepare(
        &self,
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        check_cancel(cancel)?;
        let bodies: Result<Vec<_>, _> = (0..product.program().functions.len())
            .map(|index| project(product, FunctionRef::new(index), CallPolicy::Inline, cancel))
            .collect();
        check_cancel(cancel)?;
        let bodies = bodies.map_err(|error| JitPreparationError::Compile(error.to_string()))?;
        let image = self.0.compile_jit(&bodies, cancel);
        check_cancel(cancel)?;
        image.map_err(|error| JitPreparationError::Compile(format!("{error:?}")))
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), JitPreparationError> {
    cancel.check().map_err(|_| JitPreparationError::Cancelled)
}
