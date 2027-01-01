use kagari_base::cancellation::CancellationToken;
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::jit::{JitBody, JitImage, JitTargets};
use kagari_runtime::compact::jit::{JitPreparation, JitPreparationError};

pub(super) struct CraneliftPreparation(pub(super) CraneliftBackend);

// SAFETY: Runtime projects and links the exact verifier seal before this call.
// The projection preserves program-wide body order, including unsupported bodies,
// and the returned image owns the executable code for this compilation.
unsafe impl JitPreparation for CraneliftPreparation {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        check_cancel(cancel)?;
        let image = self.0.compile_jit(bodies, targets, cancel);
        check_cancel(cancel)?;
        image.map_err(|error| JitPreparationError::Compile(format!("{error:?}")))
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), JitPreparationError> {
    cancel.check().map_err(|_| JitPreparationError::Cancelled)
}
