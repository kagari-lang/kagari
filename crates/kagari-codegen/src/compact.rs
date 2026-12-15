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
/// publish roots before each potentially collecting callback, then reload
/// bank bases and current roots before further use. Only the immutable
/// array length can survive through `BindArrayLength`. A constant extent
/// on an indexed operation applies only to that use. Reload the base and
/// read mutable contents at each use.
/// The reservation leaf never touches either
/// bank or pending frames. Pass only the linked allocation class. On a
/// non-null result, initialize its complete header and tails and publish
/// the rooted result before any transfer, safepoint or fallible operation.
/// Closure dispatch must resolve the live, rooted receiver in this
/// invocation. Only the exact current generated body may match a
/// projected alternative. The resolver cannot collect, reenter, change
/// the pending chain or retain a pointer to either bank.
/// A linked callee using literals must match the invocation's actual
/// constant table owner before entry. All such indices are image-local.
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
