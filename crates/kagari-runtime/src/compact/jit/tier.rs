//! The worker serializes compilation. An adopted snapshot keeps callable
//! batches alive. Jobs keep neither their publication nor lexical units alive.
use std::{
    cmp::Reverse,
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::Builder,
};

use crate::code::{BodyId, Revision, patch::ChangedFacts, units::Unit};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::ids::FunctionRef;
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::jit::{
    JitBody, JitEntry, JitImage, JitInstruction, JitTargets, ScalarTerminator, proof::RECOVERY_WORK,
};
use rpds::{RedBlackTreeMapSync, VectorSync};

use self::{
    index::Entries,
    selection::{Kind, Selection},
};
use super::{CompileInput, Exports, JitPreparation, JitPreparationError, TieredStats};

mod index;
mod retained;
mod selection;

#[cfg(test)]
mod tests;

const QUEUE: usize = 8;
const WORK_LIMIT: usize = 8192;
const TEXT_LIMIT: usize = 8 << 20;
const TABLE_LIMIT: usize = 8 << 20;

// One byte per wire body. A positive countdown transitions once to a
// request. Entry visibility is independent of this sampling state.
const REQUESTED: u8 = 0;
const COLD: u8 = 64;
const LOOP: u8 = 8;
const SKIP: u8 = COLD + 1;
const QUEUED: u8 = SKIP + 1;

#[derive(Clone, Debug)]
pub(crate) struct Queue {
    sender: SyncSender<CompileRequest>,
    waiting: Arc<AtomicUsize>,
    published: Arc<AtomicU64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Demand {
    Ordinary,
    Exact,
    RebindLoop,
}

struct CompileRequest {
    waiting: Arc<AtomicUsize>,
    target: Weak<Cursor>,
    root: Weak<Body>,
    demand: Demand,
}

impl Queue {
    fn channel(capacity: usize) -> (Self, Receiver<CompileRequest>) {
        let (sender, receiver) = mpsc::sync_channel(capacity);
        let queue = Self {
            sender,
            published: Arc::default(),
            waiting: Arc::default(),
        };
        (queue, receiver)
    }

    pub(crate) fn start(backend: Arc<dyn JitPreparation>) -> Result<Self, JitPreparationError> {
        let (queue, recv) = Self::channel(QUEUE);
        let clock = queue.published.clone();
        // Dropping the last sender disconnects the worker. Never wait for a
        // compiler while dropping a selection or holding a publication lock.
        Builder::new()
            .name("kagari-jit".into())
            .spawn(move || {
                let mut ready = Vec::with_capacity(QUEUE);
                while let Ok(first) = recv.recv() {
                    rank_ready(first, &recv, &mut ready);
                    for (_, job) in ready.drain(..) {
                        job.run(backend.as_ref(), &clock);
                    }
                }
            })
            .map_err(|e| JitPreparationError::Compile(e.to_string()))?;
        Ok(queue)
    }
}

// Never wait to form a group. Freeze each priority once and preserve FIFO
// ties. Later arrivals cannot overtake any request in this bounded group.
fn rank_ready(
    first: CompileRequest,
    receiver: &Receiver<CompileRequest>,
    ready: &mut Vec<(u8, CompileRequest)>,
) {
    ready.push((0, first));
    ready.extend(receiver.try_iter().map(|job| (0, job)));
    if ready.len() > 1 {
        for (score, job) in &mut *ready {
            if let Some(body) = job.root.upgrade() {
                *score = job
                    .sampling(&body)
                    .count
                    .load(Ordering::Relaxed)
                    .saturating_sub(QUEUED);
            }
        }
        ready.sort_by_key(|(score, _)| Reverse(*score));
    }
}

/// Bound CFG expansion, physical slot metadata and SSA definitions.
/// Count edge transfers and operands, like switch payloads, outside
/// their instruction records.
fn charge(body: &JitBody, budget: usize) -> Option<usize> {
    let left = budget
        .checked_sub(body.slots.len())?
        .checked_sub(body.refs.len())?
        .checked_sub(body.ssa.homes.len())?
        .checked_sub(body.ssa.operands.len())?;
    let left = body
        .ssa
        .joins
        .iter()
        .try_fold(left, |rest, join| rest.checked_sub(join.input_count()))?;
    body.blocks.iter().try_fold(left, |rest, b| {
        let left = rest.checked_sub(1)?.checked_sub(b.instructions.len())?;
        let left = b.instructions.iter().try_fold(left, |rest, op| match op {
            JitInstruction::Dispatch(group) => rest.checked_sub(group.arms.len()),
            _ => Some(rest),
        })?;
        match &b.terminator {
            ScalarTerminator::Switch { cases, .. } => left.checked_sub(cases.len()),
            ScalarTerminator::Select(select) => left.checked_sub(select.values.len()),
            _ => Some(left),
        }
    })
}

/// A queued request holds neither a definition nor a publication. The
/// cursor follows only the committed successor, never a chain of drafts.
#[derive(Default)]
struct Cursor {
    live: Arc<Live>,
    current: Mutex<Weak<State>>,
    active: Mutex<Option<CancellationToken>>,
}

impl Drop for Cursor {
    fn drop(&mut self) {
        if let Some(cancel) = self
            .active
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            cancel.cancel();
        }
    }
}

pub(crate) struct JitCache {
    queue: Option<Queue>,
    cursor: Arc<Cursor>,
    state: Arc<State>,
}

struct State {
    retired: AtomicBool,
    revision: OnceLock<Weak<Revision>>,
    eager: bool,
    latest: Mutex<Arc<JitSnapshot>>,
    #[cfg(test)]
    captures: AtomicUsize,
    text_limit: usize,
    table_limit: usize,
    error: OnceLock<String>,
}

#[derive(Clone, Default)]
struct JitSnapshot {
    slots: usize,
    inputs: VectorSync<Option<Arc<Body>>>,
    // Exact general entries outlive removal from active routing. Only
    // interpreter selections can keep their defining units alive.
    detached: RedBlackTreeMapSync<BodyId, Arc<Body>>,
    inspected: Option<BodyId>,
    index: Entries,
    exports: Option<Arc<Exports>>,
    cutoff: u64,
}

impl JitSnapshot {
    fn general(&self, body: &Body) -> Option<&MachineCode> {
        Some(&self.index.get(body.id)?.code)
    }

    fn current(&self, address: u32) -> Option<&MachineCode> {
        let entry = self.index.get(self.body(address)?.id)?;
        entry.current.is_some().then_some(&entry.code)
    }

    fn body(&self, address: u32) -> Option<&Arc<Body>> {
        self.inputs.get(address as usize)?.as_ref()
    }

    fn matches(&self, body: &Arc<Body>) -> bool {
        self.body(body.address)
            .is_some_and(|active| Arc::ptr_eq(active, body))
    }

    fn directory_bytes(&self, state: &State) -> usize {
        if state.eager {
            self.index.worker_bytes.saturating_add(
                self.exports
                    .as_deref()
                    .map_or(0, |exports| exports.worker_growth),
            )
        } else {
            self.index
                .directory_bytes()
                .saturating_add(self.exports.as_deref().map_or(0, Exports::table_bytes))
        }
    }

    fn table_bytes(&self) -> usize {
        self.index
            .table_bytes()
            .saturating_add(self.exports.as_deref().map_or(0, Exports::table_bytes))
    }
}

impl State {
    fn new(snapshot: JitSnapshot, eager: bool) -> Arc<Self> {
        Arc::new(Self {
            retired: AtomicBool::new(false),
            revision: OnceLock::new(),
            eager,
            latest: Mutex::new(Arc::new(snapshot)),
            #[cfg(test)]
            captures: AtomicUsize::default(),
            text_limit: TEXT_LIMIT,
            table_limit: TABLE_LIMIT,
            error: OnceLock::new(),
        })
    }

    fn read(&self) -> Arc<JitSnapshot> {
        self.latest.lock().expect("tiered publication").clone()
    }

    fn fail(&self, message: &str) {
        self.error
            .get_or_init(|| message.chars().take(256).collect());
    }
}

#[derive(Debug)]
pub(crate) struct Body {
    address: u32,
    id: BodyId,
    owner: Weak<Unit>,
    slot: Option<FunctionRef>,
    sample: Sampling,
    hot: Option<Box<Sampling>>,
    input: JitBody,
}

#[derive(Debug)]
struct Sampling {
    count: AtomicU8,
    // A discarded worker row must still use recovery selection after a refusal.
    compiled: AtomicBool,
    retry: Mutex<Retry>,
}

#[derive(Debug)]
enum Retry {
    Ready,
    // Splitting a failed group says nothing about a later destination.
    Alone(Weak<State>),
    Waiting(Box<Pressure>),
    // Pruning expired code can replace the snapshot without changing
    // either the installation or the visible native generation.
    Declined(Weak<State>, u64),
}

// The measured cost is meaningful only for the same destination,
// snapshot and selection kind.
#[derive(Debug)]
struct Pressure {
    state: Weak<State>,
    cutoff: u64,
    alone: bool,
    text: usize,
    tables: usize,
}

impl Body {
    fn new(
        address: u32,
        id: BodyId,
        owner: Weak<Unit>,
        slot: Option<FunctionRef>,
        input: JitBody,
        sample: u8,
    ) -> Arc<Self> {
        Arc::new(Self {
            address,
            id,
            owner,
            slot,
            sample: Sampling::new(sample),
            hot: retained::loop_counter(&input),
            input,
        })
    }
}

#[derive(Debug)]
pub(crate) struct CompileResult {
    pub(crate) image: JitImage,
    live: Option<Arc<Live>>,
    origins: Box<[u32]>,
    // Only the prefix has directory entries. Private copies belong to this batch.
    published: usize,
    generation: u64,
    text: usize,
    tables: usize,
}

/// The single worker is the only producer. Any reader, including an
/// actor retaining an older view or an escaped definition, can release
/// the last allocation. Charge shared native storage once until then.
#[derive(Debug, Default)]
struct Live {
    text: AtomicUsize,
    tables: AtomicUsize,
}

impl Drop for CompileResult {
    fn drop(&mut self) {
        if let Some(live) = &self.live {
            live.text.fetch_sub(self.text, Ordering::Relaxed);
            live.tables.fetch_sub(self.table_bytes(), Ordering::Relaxed);
        }
    }
}

impl CompileResult {
    fn new(image: JitImage, origins: Box<[u32]>, generation: u64) -> Self {
        Self {
            text: image.code_bytes(),
            tables: image.table_bytes(),
            image,
            published: origins.len(),
            live: None,
            origins,
            generation,
        }
    }

    fn charge(&mut self, live: &Arc<Live>, state: &State) -> Result<(), &'static str> {
        if self.text
            > state
                .text_limit
                .saturating_sub(live.text.load(Ordering::Relaxed))
        {
            return Err("tiered text budget reached");
        }
        if self.table_bytes()
            > state
                .table_limit
                .saturating_sub(live.tables.load(Ordering::Relaxed))
        {
            return Err("tiered table budget reached");
        }
        live.text.fetch_add(self.text, Ordering::Relaxed);
        live.tables.fetch_add(self.table_bytes(), Ordering::Relaxed);
        self.live = Some(live.clone());
        Ok(())
    }

    fn table_bytes(&self) -> usize {
        self.tables
            .saturating_add(size_of::<Self>())
            .saturating_add(size_of_val(&*self.origins))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct MachineCode {
    pub(crate) batch: Arc<CompileResult>,
    local: usize,
}

impl MachineCode {
    pub(crate) fn entry(&self) -> &JitEntry {
        self.batch.image.entry(self.local).expect("published entry")
    }
}

pub(crate) struct NativeView {
    observed: u64,
    snapshot: Arc<JitSnapshot>,
}

impl NativeView {
    pub(crate) fn cutoff(&self) -> u64 {
        self.snapshot.cutoff
    }

    #[inline]
    pub(crate) fn lookup(&self, address: u32, exact: Option<BodyId>) -> Option<&Arc<Body>> {
        let active = self.snapshot.body(address);
        let Some(id) = exact else { return active };
        active
            .filter(|body| body.id == id)
            .or_else(|| self.snapshot.detached.get(&id))
    }

    pub(crate) fn exports(&self) -> Option<&Exports> {
        self.snapshot.exports.as_deref()
    }

    #[inline]
    pub(crate) fn machine(&self, id: BodyId) -> Option<(&MachineCode, bool, Option<&MachineCode>)> {
        let entry = self.snapshot.index.get(id)?;
        debug_assert!(entry.code.batch.generation <= self.cutoff());
        Some((&entry.code, entry.current.is_some(), entry.rebound()))
    }
}

impl fmt::Debug for JitCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.stats().fmt(f)
    }
}

/// New definitions and native allocation for this one edit. Drafts
/// never mutate an installed cell, including a cell shared by siblings.
#[derive(Debug)]
pub(crate) struct Changes {
    slots: usize,
    changes: ChangedFacts,
    added: Vec<Arc<Body>>,
    compiled: Option<Arc<CompileResult>>,
    pub(crate) pending_recovery: bool,
}

impl Changes {
    pub(crate) fn prepare(
        slots: usize,
        changes: ChangedFacts,
        mut bodies: Vec<Option<JitBody>>,
        (group, units, bindings): (u64, &[Arc<Unit>], &[Option<FunctionRef>]),
        image: Option<(JitImage, usize)>,
        cancel: &CancellationToken,
    ) -> Result<Self, JitPreparationError> {
        let origins: Box<[_]> = bodies
            .iter()
            .enumerate()
            // Only populated inputs may use their wire as a default origin.
            // A hole's wire can be another definition's recycled address.
            .map(|(i, b)| {
                b.as_ref()
                    .map_or(u32::MAX, |b| b.ssa.origin.unwrap_or(i as u32))
            })
            .collect();
        let mut added = Vec::new();
        let mut pending_recovery = false;
        let published = image.as_ref().map_or(bodies.len(), |(_, end)| *end);
        for (i, body) in bodies.iter_mut().take(published).enumerate() {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            let Some(input) = body else { continue };
            let sample = match &image {
                Some((image, _)) => {
                    pending_recovery |= image.entry(i).is_some_and(|e| !e.has_current());
                    SKIP
                }
                None if input.has_loop() => LOOP,
                None => COLD,
            };
            selection::map_edges(input, i, |target, interface| {
                if interface {
                    // An exact receiver proof names a local method, never
                    // an arbitrary imported position in the expanded graph.
                    let slot = bindings.get(..published)?.get(target)?.as_ref()?;
                    u32::try_from(slot.index()).ok()
                } else {
                    origins.get(target).copied()
                }
            });
            let owner = if cfg!(test) && units.is_empty() {
                Weak::new()
            } else {
                Arc::downgrade(&units[i])
            };
            added.push(Body::new(
                origins[i],
                BodyId {
                    image: group,
                    local: i as u32,
                },
                owner,
                bindings[i],
                body.take().unwrap(),
                sample,
            ));
        }
        let compiled = image.map(|(image, _)| {
            let mut result = CompileResult::new(image, origins, 0);
            result.published = published;
            Arc::new(result)
        });
        Ok(Self {
            slots,
            changes,
            added,
            compiled,
            pending_recovery,
        })
    }

    fn apply(
        &self,
        mut next: JitSnapshot,
        cancel: &CancellationToken,
    ) -> Result<(JitSnapshot, Reset), JitPreparationError> {
        #[cfg(feature = "jit-call-controls")]
        let _publication = timing::span("publication");
        let failure = |_| match cancel.check() {
            Ok(()) => JitPreparationError::InvalidImage,
            Err(_) => JitPreparationError::Cancelled,
        };
        let reset = next
            .invalidate(&self.changes, self.compiled.is_none(), cancel)
            .map_err(failure)?;
        if self.slots > next.slots
            && let Some(exports) = &mut next.exports
            && !exports.leaves.is_empty()
        {
            Arc::make_mut(exports).leaves.extend(self.slots + 1);
        }
        next.slots = self.slots;
        for body in &self.added {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            let index = body.address as usize;
            while index >= next.inputs.len() {
                next.inputs.push_back_mut(None)
            }
            next.inputs.set_mut(index, Some(body.clone()));
        }
        if let Some(batch) = &self.compiled {
            next.install(batch, &[], cancel).map_err(failure)?;
        }
        Ok((next, reset))
    }
}

impl Sampling {
    fn new(count: u8) -> Self {
        Self {
            count: AtomicU8::new(count),
            compiled: AtomicBool::new(false),
            retry: Mutex::new(Retry::Ready),
        }
    }

    // Only a newer publication can change a refusal. Never wait for
    // the worker's projection lock on the execution thread.
    fn declined(&self, state: &Arc<State>, cutoff: u64) -> bool {
        let Ok(retry) = self.retry.try_lock() else {
            return true;
        };
        matches!(&*retry, Retry::Declined(owner, generation)
                if *generation >= cutoff && owner.as_ptr() == Arc::as_ptr(state))
    }

    // A split only applies to the destination that refused the full graph.
    fn selection_kind(&self) -> Kind {
        let retry = self.retry.lock().expect("retry");
        let owner = match &*retry {
            Retry::Ready | Retry::Declined(..) => return Kind::Full,
            Retry::Alone(owner) => owner,
            Retry::Waiting(cost) => &cost.state,
        };
        let owner = owner.upgrade();
        drop(retry);
        if owner.is_some_and(|s| !s.retired.load(Ordering::Relaxed)) {
            Kind::Alone
        } else {
            Kind::Full
        }
    }

    fn waiting(&self, state: &Arc<State>, cutoff: u64, text: usize, tables: usize) -> bool {
        let mut retry = self.retry.lock().expect("projection cost");
        let Retry::Waiting(cost) = &*retry else {
            return false;
        };
        if cost.state.as_ptr() == Arc::as_ptr(state)
            && cost.cutoff == cutoff
            && (text < cost.text || tables < cost.tables)
        {
            return true;
        }
        // The last graph can be a singleton merely because the previous
        // callee exceeded the projection budget. Preserve the policy.
        *retry = if cost.alone {
            Retry::Alone(cost.state.clone())
        } else {
            Retry::Ready
        };
        false
    }

    fn retry(&self, retry: Retry) {
        *self.retry.lock().expect("deferred projection") = retry;
        self.count.store(LOOP, Ordering::Relaxed);
    }
}

impl JitCache {
    pub(crate) fn initial(
        queue: Option<Queue>,
        changes: Changes,
        cancel: &CancellationToken,
    ) -> Result<Self, JitPreparationError> {
        let (snapshot, _) = changes.apply(JitSnapshot::default(), cancel)?;
        let state = State::new(snapshot, changes.compiled.is_some());
        let cursor = Arc::new(Cursor {
            current: Mutex::new(Arc::downgrade(&state)),
            active: Mutex::default(),
            live: Arc::default(),
        });
        Ok(Self {
            queue,
            cursor,
            state,
        })
    }

    pub(crate) fn successor(&self, queue: Option<Queue>) -> Self {
        Self {
            queue,
            state: State::new(JitSnapshot::default(), self.state.eager),
            cursor: self.cursor.clone(),
        }
    }

    pub(crate) fn bind(&self, revision: Weak<Revision>) {
        self.state
            .revision
            .set(revision)
            .expect("unique cache destination");
    }

    pub(crate) fn eager(&self) -> bool {
        self.state.eager
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.queue
            .as_ref()
            .map_or(0, |queue| queue.published.load(Ordering::Acquire))
    }

    pub(crate) fn refresh(&self, cached: &mut Option<NativeView>) {
        let observed = self.epoch();
        if cached.as_ref().is_none_or(|view| view.observed != observed) {
            *cached = Some(self.capture(observed));
        }
    }

    fn capture(&self, observed: u64) -> NativeView {
        let snapshot = self.state.read();
        #[cfg(test)]
        self.state.captures.fetch_add(1, Ordering::Relaxed);
        NativeView { observed, snapshot }
    }

    #[cfg(test)]
    pub(crate) fn capture_count(&self) -> usize {
        self.state.captures.load(Ordering::Relaxed)
    }

    pub(crate) fn code_bytes(&self) -> usize {
        self.state.read().index.text
    }

    pub(crate) fn stats(&self) -> TieredStats {
        let snapshot = self.state.read();
        TieredStats {
            first_error: self.state.error.get().cloned(),
            batches: snapshot.index.batches(),
            entries: snapshot.index.count,
            detached_entries: snapshot.index.detached,
            code_bytes: snapshot.index.text,
            table_bytes: snapshot.table_bytes(),
            dependency_bytes: snapshot.index.dependency_bytes(),
        }
    }

    pub(crate) fn sampling(&self) -> bool {
        self.queue.is_some()
    }

    pub(crate) fn sample_body(&self, body: &Arc<Body>, view: Option<&NativeView>, exact: bool) {
        let Some(queue) = &self.queue else { return };
        // Only a retained invocation needs the restricted zero-credit path.
        if body.sample.count.load(Ordering::Relaxed) == SKIP
            && (!exact || body.hot.as_ref().is_none())
        {
            return;
        }
        let installed = view.and_then(|v| v.snapshot.index.get(body.id));
        if installed.is_some_and(|entry| entry.satisfies(exact)) {
            return;
        }
        let retained = exact && installed.is_some();
        let sampling = if retained {
            let Some(hot) = body.hot.as_deref() else {
                return;
            };
            hot
        } else {
            &body.sample
        };
        let slot = &sampling.count;
        let n = slot.load(Ordering::Relaxed);
        if (QUEUED..u8::MAX).contains(&n) {
            let _ = slot.compare_exchange(n, n + 1, Ordering::Relaxed, Ordering::Relaxed);
            return;
        }
        if !(1..=COLD).contains(&n) {
            return;
        }
        if n > 1 {
            let _ = slot.compare_exchange(n, n - 1, Ordering::Relaxed, Ordering::Relaxed);
            return;
        }
        // Leave the last sample for a current actor if an old view reaches it first.
        if self.state.retired.load(Ordering::Relaxed) {
            return;
        }
        let Ok(current) = self.cursor.current.try_lock() else {
            return;
        };
        if current.as_ptr() != Arc::as_ptr(&self.state) {
            return;
        }
        if sampling.declined(
            &self.state,
            view.map_or_else(|| self.epoch(), NativeView::cutoff),
        ) {
            let _ = slot.compare_exchange(n, LOOP, Ordering::Relaxed, Ordering::Relaxed);
            return;
        }
        if slot
            .compare_exchange(n, REQUESTED, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let next = if queue.waiting.fetch_add(1, Ordering::Relaxed) >= QUEUE {
            LOOP
        } else {
            let job = CompileRequest {
                root: Arc::downgrade(body),
                demand: if retained {
                    Demand::RebindLoop
                } else if exact {
                    Demand::Exact
                } else {
                    Demand::Ordinary
                },
                target: Arc::downgrade(&self.cursor),
                waiting: queue.waiting.clone(),
            };
            match queue.sender.try_send(job) {
                Ok(()) => QUEUED,
                Err(TrySendError::Full(_)) => LOOP,
                Err(TrySendError::Disconnected(_)) => {
                    self.state.fail("compiler disconnected");
                    SKIP
                }
            }
        };
        if next != QUEUED {
            queue.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        let _ = slot.compare_exchange(REQUESTED, next, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// Serialize final directory edits with worker installation. Actors
    /// never wait on this writer lock. The semantic publication lock stays
    /// free until all affected pages have been prepared.
    pub(crate) fn stage<'a>(
        &'a self,
        previous: &Self,
        changes: &Changes,
        cancel: &CancellationToken,
    ) -> Result<Option<Commit<'a>>, JitPreparationError> {
        let current = self.cursor.current.lock().expect("JIT publication");
        if current.as_ptr() != Arc::as_ptr(&previous.state) {
            return Ok(None);
        }
        let (next, reset) = changes.apply((*previous.state.read()).clone(), cancel)?;
        *self.state.latest.lock().expect("draft") = Arc::new(next);
        Ok(Some(Commit {
            current,
            state: &self.state,
            reset,
        }))
    }
}

pub(crate) struct Commit<'a> {
    current: MutexGuard<'a, Weak<State>>,
    state: &'a Arc<State>,
    reset: Reset,
}

impl Commit<'_> {
    pub(crate) fn switch(&mut self) {
        // Retirement is permanent. A fixed actor must not keep probing
        // the writer after its shared counter reaches the threshold.
        if let Some(previous) = self.current.upgrade() {
            previous.retired.store(true, Ordering::Relaxed);
        }
        *self.current = Arc::downgrade(self.state);
    }

    pub(crate) fn finish(self) {
        drop(self.current);
        for body in self.reset.retained {
            body.hot
                .as_ref()
                .unwrap()
                .count
                .store(LOOP, Ordering::Relaxed);
        }
        for body in self.reset.active {
            if let Some(hot) = body.hot.as_ref() {
                hot.count.store(LOOP, Ordering::Relaxed);
            }
            body.sample.count.store(LOOP, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Reset {
    active: Vec<Arc<Body>>,
    retained: Vec<Arc<Body>>,
}

impl CompileRequest {
    fn sampling<'a>(&self, root: &'a Body) -> &'a Sampling {
        if self.demand == Demand::RebindLoop {
            root.hot.as_deref().unwrap()
        } else {
            &root.sample
        }
    }

    fn decline(&self, state: &Arc<State>, cutoff: u64) {
        if let Some(root) = self.root.upgrade() {
            self.sampling(&root)
                .retry(Retry::Declined(Arc::downgrade(state), cutoff));
        }
    }

    fn run(self, backend: &dyn JitPreparation, clock: &AtomicU64) {
        #[cfg(feature = "jit-call-controls")]
        let _worker = timing::span("worker");
        self.waiting.fetch_sub(1, Ordering::Relaxed);
        let cancel = CancellationToken::default();
        let (destination, selection) = {
            let (Some(cursor), Some(root)) = (self.target.upgrade(), self.root.upgrade()) else {
                return;
            };
            let Some(state) = cursor.current.lock().expect("destination").upgrade() else {
                return;
            };
            let snapshot = state.read();
            if !snapshot.admits(&root)
                || snapshot
                    .index
                    .get(root.id)
                    .is_some_and(|entry| entry.satisfies(self.demand != Demand::Ordinary))
            {
                return;
            }
            // An earlier view could request a retained alternative just
            // before losing its general entry. Exact demand can start over.
            if self.demand == Demand::RebindLoop && snapshot.general(&root).is_none() {
                self.sampling(&root).count.store(LOOP, Ordering::Relaxed);
                return;
            }
            let text = state
                .text_limit
                .saturating_sub(cursor.live.text.load(Ordering::Relaxed));
            let tables = state
                .table_limit
                .saturating_sub(cursor.live.tables.load(Ordering::Relaxed))
                .saturating_sub(snapshot.directory_bytes(&state));
            if text == 0
                || tables == 0
                || self
                    .sampling(&root)
                    .waiting(&state, snapshot.cutoff, text, tables)
            {
                cursor.reclaim(&state, &snapshot, clock);
                self.sampling(&root).count.store(LOOP, Ordering::Relaxed);
                return state.fail("tiered image budget reached");
            }
            let revision = match state.revision.get() {
                Some(owner) => {
                    let Some(revision) = owner.upgrade() else {
                        self.sampling(&root).count.store(LOOP, Ordering::Relaxed);
                        return;
                    };
                    Some(revision)
                }
                None => None,
            };
            let program = revision.as_ref().map(|revision| &revision.code);
            let selected = if self.demand == Demand::RebindLoop {
                let selection = Selection::retained(&snapshot, &root, program);
                if selection.is_none() {
                    self.decline(&state, snapshot.cutoff);
                }
                Ok(selection)
            } else if snapshot.matches(&root) {
                Selection::new(&snapshot, &root, program)
            } else if self.demand != Demand::Ordinary && snapshot.general(&root).is_none() {
                Ok(Selection::detached(&snapshot, &root))
            } else {
                // A request queued before retirement has no live ordinary
                // destination. An escaping computation can request it again.
                root.sample.count.store(LOOP, Ordering::Relaxed);
                return;
            };
            let selection = match selected {
                Ok(Some(selection)) => selection,
                Ok(None) => return,
                Err(error) => {
                    if snapshot.general(&root).is_some() {
                        self.decline(&state, snapshot.cutoff);
                    }
                    return state.fail(error);
                }
            };
            *cursor.active.lock().expect("worker cancellation") = Some(cancel.clone());
            (Arc::downgrade(&state), selection)
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            CompileInput {
                bodies: &selection.bodies,
                targets: if selection.kind == Kind::Exact {
                    JitTargets::Exact
                } else {
                    JitTargets::Worker
                },
                slots: selection.slots,
                required: None,
            }
            .compile(backend, &cancel)
        }));
        let Some(cursor) = self.target.upgrade() else {
            return;
        };
        cursor.active.lock().expect("worker cancellation").take();
        let retry = || {
            if let Some(root) = self.root.upgrade() {
                self.sampling(&root).count.store(LOOP, Ordering::Relaxed);
            }
        };
        let Selection {
            bodies,
            origins,
            kind,
            omitted,
            ..
        } = selection;
        let context = kind != Kind::Exact && bodies.iter().skip(1).any(Option::is_some);
        drop(bodies);
        let cancelled =
            cancel.check().is_err() || matches!(result, Ok(Err(JitPreparationError::Cancelled)));
        let refused = matches!(&result, Ok(Ok(image)) if image.entry(0).is_none() && !image.is_proof_skipped())
            || matches!(result, Ok(Err(JitPreparationError::Compile(_))));
        let result = match result {
            _ if cancelled => Err("tiered compilation cancelled".to_owned()),
            Err(_) => Err("tiered compiler panicked".to_owned()),
            Ok(Err(error)) => Err(error.to_string()),
            Ok(Ok(image)) if image.entry(0).is_some() => Ok(image),
            Ok(Ok(image)) if image.is_proof_skipped() => {
                #[cfg(feature = "jit-call-controls")]
                timing::count("proof_rejected", 1);
                Err("no publishable optimized entry".to_owned())
            }
            Ok(Ok(_)) => Err("no native entry for selected body".to_owned()),
        };
        let Some(state) = destination.upgrade() else {
            return retry();
        };
        // This engine has one worker. Only a semantic publication can
        // race it. Keep both allocation owners outside the guard so a
        // backend destructor can safely reenter on rejection or eviction.
        let previous = state.read();
        let mut result = result.and_then(|image| {
            let generation = clock
                .load(Ordering::Relaxed)
                .checked_add(1)
                .ok_or_else(|| "tiered publication counter exhausted".to_owned())?;
            let mut batch = CompileResult::new(image, origins, generation);
            batch.published = 1;
            Ok(Arc::new(batch))
        });
        let current = cursor.current.lock().expect("publication");
        // Matching a list of body addresses would miss a new implementor
        // of an existing interface. Each revision has exactly one State.
        if !current.ptr_eq(&destination) {
            return retry();
        }
        // Do not keep interpreter code alive during compilation. Pin only
        // the admitted exact destination through publication.
        let _owner = if kind == Kind::Exact {
            let Some(root) = self.root.upgrade() else {
                return;
            };
            let unit = root.owner.upgrade();
            if unit.is_none() && !previous.matches(&root) {
                return;
            }
            unit
        } else {
            None
        };
        let fail = |reason: &str, can_split: bool| {
            if cancelled {
                retry();
            } else if can_split
                && context
                && let Some(root) = self.root.upgrade()
                && previous.general(&root).is_none()
            {
                root.sample.retry(Retry::Alone(Arc::downgrade(&state)));
            } else {
                self.decline(&state, previous.cutoff);
            }
            state.fail(reason);
        };
        let batch = match &mut result {
            Ok(batch) => batch,
            Err(reason) => return fail(reason, refused),
        };
        let generation = batch.generation;
        // Only the backend can certify the final caller under zero credit.
        if self.demand == Demand::RebindLoop
            && !batch
                .image
                .entry(0)
                .expect("validated worker entry")
                .allows_retained_current()
        {
            self.decline(&state, previous.cutoff);
            return;
        }
        // Preserve the full projection under temporary pressure.
        let text = batch.text;
        let tables = batch.table_bytes();
        let postpone = |reason: &str, growth: usize, guard: MutexGuard<'_, Weak<State>>| {
            let Some(root) = self.root.upgrade() else {
                return;
            };
            let tables = tables.saturating_add(growth);
            // Discount allocations held only by earlier readers when
            // deciding whether the group must be split. Actual admission
            // still charges every live allocation until its last reader.
            if text > state.text_limit || tables > state.table_limit {
                return fail(reason, true);
            }
            let blocked = !state.eager
                && (previous.index.text.saturating_add(text) > state.text_limit
                    || previous.table_bytes().saturating_add(tables) > state.table_limit);
            if blocked
                && ((context && previous.general(&root).is_none())
                    || (kind == Kind::Full && previous.current(root.address).is_some()))
            {
                // A reclaimed root has no fallback left. Like a cold root,
                // it can split if the group still cannot fit after cleanup.
                if previous.index.detached != 0 {
                    drop(guard);
                    cursor.reclaim(&state, &previous, clock);
                    if state.retired.load(Ordering::Relaxed)
                        || state.read().cutoff != previous.cutoff
                    {
                        return retry();
                    }
                }
                return fail(reason, true);
            }
            let cost = Pressure {
                state: Arc::downgrade(&state),
                cutoff: previous.cutoff,
                alone: kind == Kind::Alone,
                text,
                tables,
            };
            self.sampling(&root).retry(Retry::Waiting(Box::new(cost)));
            state.fail(reason);
        };
        if let Err(reason) = Arc::get_mut(batch)
            .expect("unpublished batch")
            .charge(&cursor.live, &state)
        {
            return postpone(reason, 0, current);
        }
        #[cfg(feature = "jit-call-controls")]
        let _publication = timing::span("publication");
        let mut next = (*previous).clone();
        let exact = if kind == Kind::Exact {
            let Some(root) = self.root.upgrade() else {
                return;
            };
            if self.demand == Demand::RebindLoop {
                if let Err(reason) = next.install_rebound(&root, batch, &cancel) {
                    return fail(reason, false);
                }
            } else {
                next.index.put(
                    &root,
                    MachineCode {
                        batch: batch.clone(),
                        local: 0,
                    },
                    None,
                    &[],
                );
                next.index.detached += 1;
            }
            Some(root)
        } else {
            match next.install(batch, &omitted, &cancel) {
                Ok(true) => {
                    if kind == Kind::Alone {
                        let id = next.body(batch.origins[0]).expect("selected root").id;
                        next.index.isolated.insert_mut(id);
                    }
                }
                // Two declined roots must never wake one another with
                // empty publications.
                Ok(false) => return fail("no publishable optimized entry", false),
                Err(reason) => return fail(reason, false),
            }
            None
        };
        if cursor
            .live
            .tables
            .load(Ordering::Relaxed)
            .saturating_add(next.directory_bytes(&state))
            > state.table_limit
        {
            let growth = next
                .directory_bytes(&state)
                .saturating_sub(previous.directory_bytes(&state));
            return postpone("tiered table budget reached", growth, current);
        }
        next.cutoff = generation;
        if let Some(body) = exact {
            if self.demand != Demand::RebindLoop
                && let Some(hot) = body.hot.as_ref()
            {
                hot.count.store(LOOP, Ordering::Relaxed);
            }
        } else if let Some(root) = self.root.upgrade() {
            root.sample.compiled.store(true, Ordering::Relaxed);
        }
        *state.latest.lock().expect("worker publication") = Arc::new(next);
        clock.store(generation, Ordering::Release);
        drop(current);
    }
}

impl CompileResult {
    /// In AOT batches private origins are producer wires. Preserve their
    /// ordinary slot even after an address is reused by another revision.
    pub(crate) fn bind_aot(&mut self, slots: &[Option<FunctionRef>]) {
        self.origins = slots
            .iter()
            .map(|id| id.map_or(u32::MAX, |id| id.index() as u32))
            .collect();
    }

    pub(crate) fn aot_slot(&self, wire: u32) -> Option<FunctionRef> {
        let slot = *self.origins.get(wire as usize)?;
        (slot != u32::MAX).then(|| FunctionRef::new(slot as usize))
    }

    pub(crate) fn mounted(image: JitImage) -> Arc<Self> {
        Arc::new(Self::new(image, Box::default(), 0))
    }
}

impl MachineCode {
    pub(crate) fn mounted(batch: &Arc<CompileResult>, local: usize) -> Self {
        Self {
            batch: batch.clone(),
            local,
        }
    }
}

#[cfg(test)]
impl JitCache {
    fn new(queue: Queue, bodies: Vec<Option<JitBody>>) -> Self {
        let cancel = CancellationToken::default();
        let slots = tests::bindings(bodies.len());
        let changes = Changes::prepare(
            bodies.len(),
            ChangedFacts::default(),
            bodies,
            (0, &[], &slots),
            None,
            &cancel,
        )
        .unwrap();
        Self::initial(Some(queue), changes, &cancel).unwrap()
    }

    fn sample(&self, i: usize) {
        self.sample_body(self.state.read().body(i as u32).unwrap(), None, false);
    }

    fn image(&self, index: usize, cutoff: u64) -> Option<Arc<CompileResult>> {
        let snapshot = self.state.read();
        let selected = snapshot.current(index as u32)?;
        (selected.batch.generation <= cutoff).then(|| selected.batch.clone())
    }
}
