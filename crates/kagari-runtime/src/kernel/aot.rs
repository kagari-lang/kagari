//! Source-free bridge to the private Runtime's explicit native artifact entry.
use super::{
    api::engine::Engine,
    vm::{ExecutionError, Limits},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{compact::verify::VerifiedCompactProgram, program::ModuleRef};
use kagari_exec::{abi::native_call::JitValue, native::NativeCompilationProduct};

pub(crate) unsafe fn run_trusted(
    program: VerifiedCompactProgram,
    owner: ModuleRef,
    native: NativeCompilationProduct,
    cancel: &CancellationToken,
) -> Result<JitValue, String> {
    // SAFETY: this bridge forwards the caller's exact-image and ABI obligations.
    let linked = unsafe { Engine::default().link_native_entry(program, owner, native, cancel) }
        .map_err(|error| error.to_string())?;
    linked
        .runtime(Limits::default())
        .run_native_entry_abi(cancel)
        .map_err(|ExecutionError { fault, location }| match location {
            Some(location) => format!("{fault} at Compact word PC {}", location.pc),
            None => fault.to_string(),
        })
}
