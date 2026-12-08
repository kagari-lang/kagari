//! Internal bridge to the Compact Runtime artifact entry. Not a public execution-selection policy.
use crate::kernel::aot;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{compact::verify::VerifiedCompactProgram, program::ModuleRef};
use kagari_exec::{abi::native_call::JitValue, native::NativeCompilationProduct};

/// Link a self-contained verified product and run its normal artifact entry
/// through the private Compact Runtime. This explicitly requires native code
/// for that entry and never falls back to interpretation.
///
/// # Safety
/// The caller must trust the resolved code and dependencies to implement this
/// exact verified product's entry and Compact ABI without unwinding. The code,
/// owner and dependencies must remain valid and immutable for all use.
pub unsafe fn run_trusted(
    program: VerifiedCompactProgram,
    owner: ModuleRef,
    native: NativeCompilationProduct,
    cancel: &CancellationToken,
) -> Result<JitValue, String> {
    // SAFETY: the caller guarantees the precise verified product and trusted ABI.
    unsafe { aot::run_trusted(program, owner, native, cancel) }
}
