//! Exercise native placement and fallback with a backend declining
//! every entry. Tests can arm the release hook during image retirement.
use crate::{
    code::{Bindings, LinkError, StagedProgram},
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
        if self.0.swap(false, Ordering::SeqCst) {
            panic!("retiring first closure image");
        }
    }
}

// SAFETY: the table preserves the complete wire order and has no machine entries.
unsafe impl JitPreparation for ProjectionOnly {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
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
) -> Result<StagedProgram, LinkError> {
    let config = JitPreparationConfig {
        backend: Some(Arc::new(ProjectionOnly::default())),
        ..Default::default()
    };
    StagedProgram::link_initial(product, Bindings::default(), &config, cancel)
}
