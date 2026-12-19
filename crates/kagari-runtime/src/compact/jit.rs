//! Source-free preparation boundary for an opt-in trusted JIT backend.
mod bindings;
pub(crate) mod tier;

use self::tier::Queue;
use std::{
    fmt,
    sync::{Arc, Mutex},
};

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    ids::FunctionRef,
    jit::{JitBody, JitImage, JitLeafBinding, LeafExport},
};
use thiserror::Error;

/// Runtime entries while counting is enabled. Private transfers and
/// expanded calls inside an entry do not cross this boundary.
/// Resuming an existing frame does not count as another entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BackendCounts {
    pub interpreted: u64,
    pub jit: u64,
    pub aot: u64,
}

/// Deterministic invocation work reported by the diagnostic JIT instrumentation.
#[cfg(feature = "jit-dump")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InvocationWork {
    pub first_entry: Option<InvocationEntry>,
    pub runtime_entries: u64,
    pub private_entries: u64,
    pub helpers: usize,
    pub allocations: usize,
    pub allocated_bytes: usize,
    pub collections: usize,
}

/// First observed Runtime transfer during a measured synchronous invocation.
#[cfg(feature = "jit-dump")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvocationEntry {
    Interpreted,
    Jit,
    Aot,
}

/// Observe the work performed by one synchronous invocation on this thread.
/// Returns no observation if a diagnostic scope already owns the thread.
#[cfg(feature = "jit-dump")]
pub fn measure_invocation<T>(run: impl FnOnce() -> T) -> (T, Option<InvocationWork>) {
    jit_metrics::measure(run)
}

/// Compile one immutable projection independently of actors and publication locks.
/// Ordinary slots are indexed by wire function. A retained batch appends
/// private callers after the adopted wire prefix. Their direct targets
/// refer to that prefix. Empty slots have no entry in this batch.
/// Eager installations may request these batches on a background worker.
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
    compiler: Option<Arc<Compiler>>,
    tiered: bool,
    pub(crate) require_entry: bool,
}

// The engine and all linked generations share one backend and queue.
// Eager installations pay for a worker only when a retained root can
// benefit. The queue holds weak job destinations, never code leases.
struct Compiler {
    backend: Arc<dyn JitPreparation>,
    queue: Mutex<Option<Queue>>,
}

impl fmt::Debug for JitPreparationConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JitPreparationConfig")
            .field("tiered", &self.tiered())
            .field("enabled", &self.enabled())
            .field("require_entry", &self.require_entry)
            .finish()
    }
}

impl JitPreparationConfig {
    pub(crate) fn eager(backend: Arc<dyn JitPreparation>, require_entry: bool) -> Self {
        Self {
            compiler: Some(Arc::new(Compiler {
                backend,
                queue: Mutex::default(),
            })),
            tiered: false,
            require_entry,
        }
    }

    pub(crate) fn enable_tiering(&mut self) -> Result<(), JitPreparationError> {
        if !self.require_entry {
            self.worker()?;
            self.tiered = true;
        }
        Ok(())
    }

    pub(crate) fn enabled(&self) -> bool {
        self.compiler.is_some()
    }

    pub(crate) fn tiered(&self) -> bool {
        self.tiered && !self.require_entry
    }

    pub(crate) fn worker(&self) -> Result<Queue, JitPreparationError> {
        let compiler = self.compiler.as_ref().expect("enabled JIT");
        let mut shared = compiler.queue.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(queue) = &*shared {
            return Ok(queue.clone());
        }
        let queue = Queue::start(Arc::clone(&compiler.backend))?;
        *shared = Some(queue.clone());
        Ok(queue)
    }

    pub(crate) fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        wire_entry: Option<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<Option<PublishedJit>, JitPreparationError> {
        let image = if let Some(compiler) = &self.compiler {
            let result = compiler.backend.prepare(bodies, cancel);
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            Some(PublishedJit::link(result?, bodies, None, cancel)?)
        } else {
            None
        };
        if self.require_entry
            && wire_entry
                .and_then(|wire| image.as_ref()?.image.entry(wire.index()))
                .is_none()
        {
            return Err(JitPreparationError::UnsupportedEntry);
        }
        Ok(image)
    }
}

/// The batch owns its machine code. Earlier exports remain pinned by
/// the same lease's preceding immutable batches. Nothing points forward.
#[derive(Debug)]
pub(crate) struct PublishedJit {
    pub(crate) image: JitImage,
    pub(crate) exports: Exports,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Exports {
    pub(crate) leaves: bindings::Bindings,
    pub(crate) closures: bindings::Bindings,
    pub(crate) peak: usize,
}

impl Exports {
    fn table_bytes(&self) -> usize {
        self.leaves
            .table_bytes()
            .saturating_add(self.closures.table_bytes())
    }
}

impl PublishedJit {
    fn link(
        image: JitImage,
        bodies: &[Option<JitBody>],
        previous: Option<&Exports>,
        cancel: &CancellationToken,
    ) -> Result<Self, JitPreparationError> {
        let invalid = || JitPreparationError::Compile("invalid native body table".into());
        if image.body_count() != bodies.len() {
            return Err(invalid());
        }
        // The trusted compiler owns machine offsets and stack accounting.
        // Check their association with this exact projection before linking.
        for function in image.functions() {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            if image.entry(function.body as usize).is_none()
                || function.positions.iter().any(|position| {
                    bodies
                        .get(position.body as usize)
                        .is_none_or(Option::is_none)
                })
            {
                return Err(invalid());
            }
        }
        let mut exports = previous.cloned().unwrap_or_default();
        for (wire, body) in bodies.iter().enumerate() {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            let Some(entry) = image.entry(wire) else {
                continue;
            };
            let body = body.as_ref().ok_or_else(invalid)?;
            if let Some((function, stack)) = entry.leaf() {
                let (bindings, slot, count, signature) = match body.export_leaf {
                    Some(LeafExport::Slot(slot)) if (slot as usize) < bodies.len() => {
                        (&mut exports.leaves, slot as usize, bodies.len() + 1, 0)
                    }
                    Some(LeafExport::Closure { tag, signature, .. })
                        if tag != 0 && tag != u16::MAX && signature != 0 =>
                    {
                        let slot = usize::from(tag);
                        (&mut exports.closures, slot, slot + 2, signature)
                    }
                    _ => return Err(invalid()),
                };
                bindings.set(
                    slot,
                    count,
                    JitLeafBinding {
                        function: Some(function),
                        body: wire as u32,
                        signature,
                    },
                );
                exports.peak = exports.peak.max(stack);
            }
        }
        Ok(Self { image, exports })
    }
}

/// Diagnostic snapshot for one exact tiered product. Concurrent installation
/// may add another batch after this snapshot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TieredStats {
    /// Immutable machine-code batches published for this generation.
    pub batches: usize,
    /// Distinct published body indices, excluding private copies of adopted helpers.
    pub entries: usize,
    /// Machine text, excluding page rounding and compiler bookkeeping.
    pub code_bytes: usize,
    /// Installed entry, origin and current binding tables, excluding allocator overhead.
    pub table_bytes: usize,
    /// First optional compilation failure, truncated to 256 characters.
    pub first_error: Option<String>,
}
