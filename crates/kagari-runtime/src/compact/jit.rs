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
use kagari_bytecode::native::{jit::ProjectionRequest, scalar::Rejection};
#[cfg(feature = "jit-dump")]
use kagari_bytecode::word::Opcode;
use kagari_exec::{
    ids::FunctionRef,
    jit::{
        Assumption, JitBody, JitImage, LeafExport,
        origins::{Function, StackMap, Transition},
    },
};
use rpds::{HashTrieMapSync, RedBlackTreeMapSync};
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

/// Original direct site in the observed current entry. A static decision
/// does not establish execution. Only a matching bridge reports a miss.
#[cfg(feature = "jit-dump")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallDecision {
    pub body: u32,
    pub pc: usize,
    pub target: Option<usize>,
    pub expansion: &'static str,
    pub route: &'static str,
    pub miss: Option<&'static str>,
}

/// Deterministic invocation work reported by the diagnostic JIT instrumentation.
#[cfg(feature = "jit-dump")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InvocationWork {
    pub first_entry: Option<InvocationEntry>,
    /// First helper in execution order, including nested calls.
    pub first_helper: Option<(u32, usize, Opcode)>,
    /// First outer call bridge if directly attributable, or the sole planned site without a bridge.
    pub direct: Option<CallDecision>,
    pub runtime_entries: u64,
    pub private_entries: u64,
    /// Transfers through a Runtime helper site, excluding raw callbacks.
    pub helpers: usize,
    /// Transfers through the general Native invoker, including from helpers.
    pub native_calls: usize,
    /// Calls into the compiled Native leaf bridge. Raw byte moves count only bytes.
    pub leaves: usize,
    /// Bytes written by bulk slot moves and flat string writers.
    pub copied_bytes: usize,
    /// Managed charge at the last collection commit or sweep step.
    pub last_live: Option<usize>,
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
/// Direct targets and optimizer evidence use indices local to this batch.
/// Runtime origins and ordinary leaf slots are supplied separately.
/// Only indices below `target_end` may publish entries or export leaves.
/// Context can supply private implementations. Empty slots have no entry.
/// Eager installations may request these batches on a background worker.
///
/// # Safety
/// Each populated entry must implement the JIT ABI and semantics of the exact
/// verified body at its index, including safepoints, stack bounds and no unwind.
/// The general route supports arbitrary rebinding. Optimized routes must
/// report all mutable assumptions, including transitive absorbed facts.
/// Unsupported bodies must have no entry. Preparation must not execute script.
pub unsafe trait JitPreparation: Send + Sync {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        target_end: usize,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError>;
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum JitPreparationError {
    #[error("Compact JIT preparation cancelled")]
    Cancelled,
    #[error("invalid native body table")]
    InvalidImage,
    #[error("Compact JIT compilation failed: {0}")]
    Compile(String),
    #[error("the requested artifact entry is not supported by the Compact JIT, {0}")]
    UnsupportedEntry(EntryRejection),
}

/// The wire function is local to the candidate image or patch.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum EntryRejection {
    #[error("missing artifact entry")]
    Missing,
    #[error("{function:?} failed projection, {reason}")]
    Projection {
        function: FunctionRef,
        reason: Rejection,
    },
    #[error("backend omitted projected entry {0:?}")]
    Backend(FunctionRef),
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

    pub(crate) fn projection(&self, entry: Option<FunctionRef>) -> Option<ProjectionRequest> {
        self.enabled().then(|| ProjectionRequest {
            required: entry.filter(|_| self.require_entry),
            #[cfg(feature = "jit-dump")]
            on_rejection: if jit_metrics::enabled() {
                Some(jit_metrics::rejection)
            } else {
                None
            },
            #[cfg(not(feature = "jit-dump"))]
            on_rejection: None,
        })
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

    pub(crate) fn backend(&self) -> &dyn JitPreparation {
        self.compiler
            .as_ref()
            .expect("enabled JIT")
            .backend
            .as_ref()
    }
}

/// Dense checked projection for an eager batch or bounded worker graph.
pub(crate) struct CompileInput<'a> {
    pub(crate) bodies: &'a [Option<JitBody>],
    pub(crate) target_end: usize,
    pub(crate) slots: usize,
    pub(crate) required: Option<FunctionRef>,
}

impl CompileInput<'_> {
    pub(crate) fn compile(
        self,
        backend: &dyn JitPreparation,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        if self.target_end > self.bodies.len()
            || self
                .required
                .is_some_and(|id| id.index() >= self.target_end)
        {
            return Err(JitPreparationError::Compile(
                "invalid native target range".into(),
            ));
        }
        let result = backend.prepare(self.bodies, self.target_end, cancel);
        cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
        let image = result?;
        validate(&image, self.bodies, self.target_end, self.slots, cancel)?;
        if let Some(id) = self.required
            && image.entry(id.index()).is_none()
        {
            return Err(JitPreparationError::UnsupportedEntry(
                EntryRejection::Backend(id),
            ));
        }
        Ok(image)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Exports {
    pub(crate) leaves: bindings::Bindings,
    pub(crate) closures: HashTrieMapSync<u64, bindings::Bindings>,
    closure_bytes: usize,
    worker_growth: usize,
    stacks: RedBlackTreeMapSync<usize, usize>,
    pub(crate) peak: usize,
}

impl Exports {
    fn table_bytes(&self) -> usize {
        self.leaves.table_bytes().saturating_add(self.closure_bytes)
    }
}

fn valid_homes(map: &StackMap) -> bool {
    const WORD: u32 = size_of::<u64>() as u32;
    let valid = |offset: u32| offset.is_multiple_of(WORD) && offset < map.span;
    // A duplicate home would be visited twice during moving writeback.
    map.span.is_multiple_of(WORD)
        && map.tail.is_none_or(valid)
        && map.roots.windows(2).all(|pair| pair[0] < pair[1])
        && map
            .roots
            .iter()
            .all(|&root| valid(root) && Some(root) != map.tail)
}

fn valid_stack_maps(function: &Function) -> bool {
    let mut maps = function.stack_maps.iter();
    let mut previous = 0;
    for site in &function.returns {
        if site.offset <= previous || site.offset > function.bytes {
            return false;
        }
        previous = site.offset;
        match site.transition {
            Transition::Poll(_) | Transition::ForLoopBackEdge(_) => continue,
            Transition::Adapter
            | Transition::Private(_)
            | Transition::Call(_)
            | Transition::Effect(_) => {
                let Some(map) = maps.next() else { return false };
                if map.offset != site.offset
                    || !valid_homes(map)
                    || (!matches!(site.transition, Transition::Private(_)) && !map.roots.is_empty())
                {
                    return false;
                }
            }
        }
    }
    maps.next().is_none()
}

fn validate(
    image: &JitImage,
    bodies: &[Option<JitBody>],
    target_end: usize,
    slots: usize,
    cancel: &CancellationToken,
) -> Result<(), JitPreparationError> {
    let invalid = || JitPreparationError::InvalidImage;
    if image.body_count() != bodies.len() {
        return Err(invalid());
    }
    let mut end = 0;
    for function in image.functions() {
        cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
        let local = function.body as usize;
        if function.start < end
            || function.bytes == 0
            || image.entry(local).is_none()
            || function.runtime_body as usize != JitBody::runtime_origin(bodies, local)
            || !valid_stack_maps(function)
            || function
                .positions
                .iter()
                .any(|p| bodies.get(p.body as usize).is_none_or(Option::is_none))
        {
            return Err(invalid());
        }
        end = function
            .start
            .checked_add(function.bytes as usize)
            .ok_or_else(invalid)?;
    }
    for (wire, body) in bodies.iter().enumerate() {
        cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
        let Some(entry) = image.entry(wire) else {
            continue;
        };
        let body = body.as_ref().ok_or_else(invalid)?;
        // A maximum over a batch or binding directory cannot distinguish a
        // missing bound from a smaller valid one. Check before aggregation.
        if entry.select(false).stack_bytes() == 0 || entry.select(true).stack_bytes() == 0 {
            return Err(invalid());
        }
        for &assumption in entry.assumptions() {
            let input = assumption.input() as usize;
            if bodies.get(input).is_none_or(Option::is_none)
                || matches!(assumption, Assumption::Private(_)) && image.entry(input).is_none()
            {
                return Err(invalid());
            }
        }
        if let Some((_, peak)) = entry.leaf() {
            if peak == 0 || wire >= target_end {
                return Err(invalid());
            }
            match body.export_leaf {
                Some(LeafExport::Slot(slot)) if (slot as usize) < slots => {}
                Some(LeafExport::Closure { tag, signature, .. })
                    if tag != 0 && tag != u16::MAX && signature != 0 => {}
                _ => return Err(invalid()),
            }
        }
    }
    Ok(())
}

/// Diagnostic snapshot for one exact tiered product. Concurrent installation
/// may add another batch after this snapshot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TieredStats {
    /// Immutable machine-code batches published for this generation.
    pub batches: usize,
    /// Distinct published body indices, excluding private copies of adopted helpers.
    pub entries: usize,
    /// General entries reachable only through displaced definitions.
    pub detached_entries: usize,
    /// Machine text, excluding page rounding and compiler bookkeeping.
    pub code_bytes: usize,
    /// Installed entry, origin, stack and current binding tables, excluding allocator overhead.
    pub table_bytes: usize,
    /// Portion of installed tables used for retained alternatives and
    /// their proof storage, forward evidence and reverse membership.
    pub dependency_bytes: usize,
    /// First optional compilation failure, truncated to 256 characters.
    pub first_error: Option<String>,
}
