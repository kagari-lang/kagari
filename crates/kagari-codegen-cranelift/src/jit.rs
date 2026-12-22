//! Per-product JIT finalization and ownership of executable pages.
pub(crate) mod compact;
mod text;

use cranelift_jit::JITModule;
use kagari_exec::abi::native::NativeCodeOwner;
use std::{fmt, sync::Mutex};

// JITModule is Send but contains non-Sync compiler bookkeeping. Only exclusive
// compilation and final Drop access it through get_mut; finalized calls neither
// read this state nor take a lock.
struct CodeMemory(Mutex<Option<JITModule>>);

impl fmt::Debug for CodeMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CraneliftCodeMemory")
            .finish_non_exhaustive()
    }
}

impl NativeCodeOwner for CodeMemory {}

impl Drop for CodeMemory {
    fn drop(&mut self) {
        if let Some(module) = self.0.get_mut().expect("code owner is never locked").take() {
            // SAFETY: the last product owner is gone. Callers retain the owner
            // throughout invocation, including synchronous reentry.
            unsafe { module.free_memory() };
        }
    }
}
