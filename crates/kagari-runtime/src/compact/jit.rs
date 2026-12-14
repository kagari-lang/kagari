//! Source-free preparation boundary for an opt-in trusted JIT backend.
pub(crate) mod tier;

use std::{fmt, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    ids::FunctionRef,
    jit::{JitBody, JitImage},
};
use thiserror::Error;

/// Counts of script frames that began executing while observation was enabled.
/// Resuming an existing frame does not count as another entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BackendCounts {
    pub interpreted: u64,
    pub jit: u64,
    pub aot: u64,
}

/// Compile one immutable projection independently of actors and publication locks.
/// Slots are indexed by wire function. Empty slots remain interpreted.
///
/// # Safety
/// Each populated entry must implement the JIT ABI and semantics of the exact
/// verified body at its index, including safepoints, stack bounds and no unwind.
/// Unsupported bodies must have no entry. Preparation must not execute script.
pub unsafe trait JitPreparation: Send + Sync {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError>;
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum JitPreparationError {
    #[error("Compact JIT preparation cancelled")]
    Cancelled,
    #[error("Compact JIT compilation failed: {0}")]
    Compile(String),
    #[error("the requested artifact entry is not supported by the Compact JIT")]
    UnsupportedEntry,
}

#[derive(Clone, Default)]
pub(crate) struct JitPreparationConfig {
    pub(crate) backend: Option<Arc<dyn JitPreparation>>,
    pub(crate) queue: Option<tier::Queue>,
    pub(crate) require_entry: bool,
}

impl fmt::Debug for JitPreparationConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JitPreparationConfig")
            .field("tiered", &self.queue.is_some())
            .field("enabled", &self.backend.is_some())
            .field("require_entry", &self.require_entry)
            .finish()
    }
}

impl JitPreparationConfig {
    pub(crate) fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        wire_entry: Option<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<Option<JitImage>, JitPreparationError> {
        let image = if let Some(backend) = &self.backend {
            let result = backend.prepare(bodies, cancel);
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            let image = result?;
            if !valid_entries(&image, bodies) {
                return Err(JitPreparationError::Compile(
                    "invalid native body table".into(),
                ));
            }
            Some(image)
        } else {
            None
        };
        if self.require_entry
            && wire_entry
                .and_then(|wire| image.as_ref()?.entry(wire.index()))
                .is_none()
        {
            return Err(JitPreparationError::UnsupportedEntry);
        }
        Ok(image)
    }
}

pub(crate) fn valid_entries(image: &JitImage, bodies: &[Option<JitBody>]) -> bool {
    image.body_count() == bodies.len()
        && bodies
            .iter()
            .enumerate()
            .all(|(index, body)| body.is_some() || image.entry(index).is_none())
}

/// Diagnostic snapshot for one exact tiered product. Concurrent installation
/// may add another batch after this snapshot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TieredStats {
    /// Immutable machine-code batches published for this generation.
    pub batches: usize,
    /// Number of bodies with a native entry in those batches.
    pub entries: usize,
    /// Machine text, excluding page rounding and compiler bookkeeping.
    pub code_bytes: usize,
    /// First optional compilation failure, truncated to 256 characters.
    pub first_error: Option<String>,
}
