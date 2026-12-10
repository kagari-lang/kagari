//! Per-product JIT finalization and ownership of executable pages.
mod compact;

#[cfg(test)]
use crate::internal_error;
#[cfg(test)]
use cranelift_codegen::isa::TargetIsa;
#[cfg(test)]
use cranelift_jit::JITBuilder;
use cranelift_jit::JITModule;
#[cfg(test)]
use cranelift_module::{FuncId, default_libcall_names};
#[cfg(test)]
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::abi::native::NativeCodeOwner;
#[cfg(test)]
use kagari_exec::{
    abi::native::ExecutableEntryPoint,
    native::{ExecutableFunctionArtifact, NativeCompilationProduct},
};
#[cfg(test)]
use std::sync::Arc;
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

// Exercise the AOT scalar ABI in memory without deploying a platform bundle.
#[cfg(test)]
pub(super) fn finalize_scalar_entry<T>(
    isa: Arc<dyn TargetIsa>,
    lower: impl FnOnce(
        &mut JITModule,
    ) -> Result<(FuncId, ExecutableFunctionArtifact, T), BackendCompileError>,
) -> Result<(NativeCompilationProduct, T), BackendCompileError> {
    let jit = JITBuilder::with_isa(isa, default_libcall_names());
    let mut memory = CodeMemory(Mutex::new(Some(JITModule::new(jit))));
    let module = memory
        .0
        .get_mut()
        .expect("exclusive owner")
        .as_mut()
        .expect("new owner");
    let (id, mut artifact, evidence) = lower(module)?;
    module
        .finalize_definitions()
        .map_err(|e| internal_error(format!("finalize native entry: {e}")))?;
    let ExecutableEntryPoint::Symbol(symbol) = artifact.code.entry else {
        unreachable!("lowered symbol")
    };
    artifact.code.entry = ExecutableEntryPoint::Native {
        symbol,
        address: module.get_finalized_function(id) as usize,
    };
    Ok((
        NativeCompilationProduct {
            artifact,
            owner: Arc::new(memory),
        },
        evidence,
    ))
}
