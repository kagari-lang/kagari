//! Native compilation boundary for independently checked Compact facts.
use crate::diagnostic::BackendCompileError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitBody, JitImage};

/// Compiles an image of verified Compact bodies for in-process execution.
///
/// # Safety
/// Each returned entry must implement the corresponding projected body under the
/// host C ABI, preserve fault PCs and the shared execution cancellation policy,
/// write the exact successful return PC without a helper, and never unwind into
/// generated code. Report a sound generated stack bound for admission and keep the code
/// live through the image owner. Managed reads and writes may use only the
/// projected fields and admitted bank windows. Release interior pointers and
/// publish roots before each callback, then reload bases before further use.
/// Compilation must not execute script code.
pub unsafe trait CompactJitCompiler {
    /// Preserve body indices and interpreter-only (`None`) entries. A compilation
    /// error or observed cancellation must not return a partially compiled image.
    fn compile_jit(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, BackendCompileError>;
}
