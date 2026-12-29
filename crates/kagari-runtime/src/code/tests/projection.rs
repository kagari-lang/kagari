//! Exercise native placement and fallback with a backend declining
//! every entry. Observe when the uninstalled image releases its owner.
use crate::{
    code::{Bindings, LinkError, Published},
    compact::jit::{JitPreparation, JitPreparationConfig, JitPreparationError},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::{
    abi::native::NativeCodeOwner,
    jit::{JitBody, JitImage},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(crate) struct ProjectionOnly(pub(crate) Arc<AtomicBool>);

#[derive(Debug)]
struct ReleaseHook(Arc<AtomicBool>);

impl NativeCodeOwner for ReleaseHook {}

impl Drop for ReleaseHook {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

// SAFETY: the table preserves the complete wire order and has no machine entries.
unsafe impl JitPreparation for ProjectionOnly {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let entries = bodies.iter().map(|_| None).collect();
        let owner = Arc::new(ReleaseHook(Arc::clone(&self.0)));
        // SAFETY: no executable addresses or dependencies are installed.
        Ok(unsafe { JitImage::new(entries, owner) })
    }
}

pub(crate) fn link_projected(
    product: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<Published, LinkError> {
    let config = JitPreparationConfig::eager(Arc::new(ProjectionOnly::default()), false);
    Published::link_initial(product, Bindings::default(), &config, cancel)
}
