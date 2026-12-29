//! The worker serializes compilation. An adopted snapshot keeps callable
//! batches alive. Jobs keep neither their publication nor lexical units alive.
use std::{
    cmp::Reverse,
    collections::HashSet,
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::Builder,
};

use crate::code::{BodyId, Revision, units::Unit};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitBody, JitEntry, JitImage, JitInstruction, ScalarTerminator};
use rpds::{RedBlackTreeMapSync, VectorSync};

use self::{index::Entries, retained::Retained, selection::Selection};
use super::{CompileInput, Exports, JitPreparation, JitPreparationError, TieredStats};

mod index;
mod retained;
mod selection;

#[cfg(test)]
mod tests;

const QUEUE: usize = 8;
const BODY_LIMIT: usize = 128;
const WORK_LIMIT: usize = 8192;
// A recovery job can merge several formerly independent requests.
// Include the read-only closure in one bounded worker allocation.
const RECOVERY_WORK: usize = 4 * WORK_LIMIT;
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

struct CompileRequest {
    waiting: Arc<AtomicUsize>,
    target: Weak<Cursor>,
    root: Weak<Body>,
    exact: bool,
    retained: bool,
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
        // compiler while dropping a lease or holding a publication lock.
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
                    .counter(&body)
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
    retained: Retained,
    exports: Option<Arc<Exports>>,
    cutoff: u64,
}

impl JitSnapshot {
    fn general(&self, body: &Body) -> Option<&MachineCode> {
        Some(&self.index.get(body.id)?.code)
    }

    fn current(&self, address: u32) -> Option<&MachineCode> {
        let entry = self.index.get(self.body(address)?.id)?;
        entry.current.then_some(&entry.code)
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
            0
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
    sample: AtomicU8,
    hot: Option<AtomicU8>,
    input: JitBody,
    retry: Mutex<Retry>,
}

#[derive(Debug)]
enum Retry {
    Group,
    Alone,
    Waiting(Box<Pressure>),
    // Pruning expired code can replace the snapshot without changing
    // either the installation or the visible native generation.
    Declined(Weak<State>, u64),
}

// A missing page may be filled by another compilation. Its cost is
// meaningful only for the same destination and selection kind.
#[derive(Debug)]
struct Pressure {
    state: Weak<State>,
    cutoff: u64,
    retained: bool,
    text: usize,
    tables: usize,
}

impl Body {
    fn new(address: u32, id: BodyId, owner: Weak<Unit>, input: JitBody, sample: u8) -> Arc<Self> {
        Arc::new(Self {
            address,
            id,
            owner,
            sample: AtomicU8::new(sample),
            hot: retained::loop_counter(&input),
            input,
            retry: Mutex::new(Retry::Group),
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

    fn charge(mut self, live: &Arc<Live>, state: &State) -> Result<Arc<Self>, &'static str> {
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
        Ok(Arc::new(self))
    }

    fn table_bytes(&self) -> usize {
        self.tables + size_of::<Self>() + size_of_val(&*self.origins)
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

    fn dependencies(&self) -> impl Iterator<Item = u32> + '_ {
        let direct = self.entry().assumptions();
        let mut extra = Vec::new();
        if direct.iter().any(|&i| i as usize >= self.batch.published) {
            // The installed sibling can have different assumptions. Follow
            // only this image's private copies. A published row already
            // owns its reverse edges, including edges back into a cycle.
            let mut seen = HashSet::<u32>::from_iter(direct.iter().copied());
            let mut pending = direct.to_vec();
            while let Some(i) = pending.pop() {
                if i as usize >= self.batch.published
                    && let Some(child) = self.batch.image.entry(i as usize)
                {
                    for &j in child.assumptions() {
                        if seen.insert(j) {
                            extra.push(j);
                            pending.push(j);
                        }
                    }
                }
            }
        }
        direct
            .iter()
            .copied()
            .chain(extra)
            .map(|index| self.batch.origins[index as usize])
    }
}

pub(crate) struct NativeView {
    observed: u64,
    pub(crate) cutoff: u64,
    snapshot: Arc<JitSnapshot>,
}

impl NativeView {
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
    pub(crate) fn machine(&self, id: BodyId) -> Option<(&MachineCode, bool)> {
        let entry = self.snapshot.index.get(id)?;
        debug_assert!(entry.code.batch.generation <= self.cutoff);
        Some((&entry.code, entry.current))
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
    retired: Vec<u32>,
    added: Vec<Arc<Body>>,
    compiled: Option<Arc<CompileResult>>,
}

impl Changes {
    pub(crate) fn prepare(
        slots: usize,
        retired: Vec<u32>,
        mut bodies: Vec<Option<JitBody>>,
        (group, units): (u64, &[Arc<Unit>]),
        image: Option<JitImage>,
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
        let published = if units.is_empty() {
            bodies.len()
        } else {
            units.len().min(bodies.len())
        };
        for (i, body) in bodies.iter_mut().take(published).enumerate() {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            let Some(input) = body else { continue };
            let sample = match &image {
                Some(_) => SKIP,
                None if input.has_loop() => LOOP,
                None => COLD,
            };
            selection::relocate(input, i, |target| origins.get(target).copied());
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
                body.take().unwrap(),
                sample,
            ));
        }
        let compiled = image.map(|image| {
            let mut result = CompileResult::new(image, origins, 0);
            result.published = published;
            Arc::new(result)
        });
        Ok(Self {
            slots,
            retired,
            added,
            compiled,
        })
    }

    fn apply(
        &self,
        mut next: JitSnapshot,
        cancel: &CancellationToken,
    ) -> Result<(JitSnapshot, Reset), &'static str> {
        let reset = next.invalidate(&self.retired, cancel)?;
        next.slots = self.slots;
        if let Some(exports) = &mut next.exports {
            Arc::make_mut(exports).leaves.extend(self.slots + 1);
        }
        for body in &self.added {
            cancel.check().map_err(|_| "cancelled")?;
            let index = body.address as usize;
            while index >= next.inputs.len() {
                next.inputs.push_back_mut(None)
            }
            next.inputs.set_mut(index, Some(body.clone()));
        }
        if let Some(batch) = &self.compiled {
            next.install(batch, cancel)?;
        }
        Ok((next, reset))
    }
}

impl Body {
    // Only a newer publication can change a refusal. An older activation
    // still submits work to the latest installation. Never
    // wait for the worker's projection lock on the execution thread.
    fn declined(&self, state: &Arc<State>, cutoff: u64) -> bool {
        let Ok(retry) = self.retry.try_lock() else {
            return true;
        };
        matches!(&*retry, Retry::Declined(owner, generation)
                if *generation >= cutoff && owner.as_ptr() == Arc::as_ptr(state))
    }

    fn waiting(
        &self,
        state: &Arc<State>,
        cutoff: u64,
        retained: bool,
        text: usize,
        tables: usize,
    ) -> bool {
        let mut retry = self.retry.lock().expect("projection cost");
        let Retry::Waiting(cost) = &*retry else {
            return false;
        };
        if cost.retained == retained
            && cost.state.as_ptr() == Arc::as_ptr(state)
            && cost.cutoff == cutoff
            && (text < cost.text || tables < cost.tables)
        {
            return true;
        }
        *retry = Retry::Alone;
        false
    }

    fn retry(&self, retry: Retry, counter: &AtomicU8) {
        *self.retry.lock().expect("deferred projection") = retry;
        counter.store(LOOP, Ordering::Relaxed);
    }
}

impl JitCache {
    pub(crate) fn initial(
        queue: Option<Queue>,
        changes: Changes,
        cancel: &CancellationToken,
    ) -> Result<Self, JitPreparationError> {
        let (snapshot, _) = changes
            .apply(JitSnapshot::default(), cancel)
            .map_err(|_| JitPreparationError::Cancelled)?;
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
        NativeView {
            observed,
            cutoff: snapshot.cutoff,
            snapshot,
        }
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
            batches: snapshot.index.batches() + snapshot.retained.len(),
            entries: snapshot.index.count + snapshot.retained.len(),
            detached_entries: snapshot.index.detached,
            code_bytes: snapshot.index.text.saturating_add(snapshot.retained.text),
            table_bytes: snapshot
                .table_bytes()
                .saturating_add(snapshot.retained.tables),
        }
    }

    pub(crate) fn sampling(&self) -> bool {
        self.queue.is_some()
    }

    pub(crate) fn sample_body(&self, body: &Arc<Body>, view: Option<&NativeView>, exact: bool) {
        let Some(queue) = &self.queue else { return };
        // Only a retained invocation needs the restricted zero-credit path.
        if body.sample.load(Ordering::Relaxed) == SKIP && (!exact || body.hot.as_ref().is_none()) {
            return;
        }
        let installed = view.and_then(|v| v.snapshot.index.get(body.id));
        let retained = exact && installed.is_some();
        let slot = if retained {
            let Some(hot) = body.hot.as_ref() else { return };
            hot
        } else {
            &body.sample
        };
        let n = slot.load(Ordering::Relaxed);
        if (QUEUED..u8::MAX).contains(&n) {
            let _ = slot.compare_exchange(n, n + 1, Ordering::Relaxed, Ordering::Relaxed);
            return;
        }
        // Skip the job before charging the shared queue. The counter is
        // shared across generations, so a later invalidation must retry.
        if n == 1
            && installed.is_some()
            && let Some(view) = view
            && ((retained
                && installed.is_some_and(|entry| {
                    entry.current && entry.code.entry().allows_retained_current()
                }))
                || body.declined(&self.state, view.cutoff))
        {
            let _ = slot.compare_exchange(n, LOOP, Ordering::Relaxed, Ordering::Relaxed);
            return;
        }
        if !(1..=COLD).contains(&n)
            || slot
                .compare_exchange(n, n - 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            || n != 1
        {
            return;
        }
        let next = if queue.waiting.fetch_add(1, Ordering::Relaxed) >= QUEUE {
            LOOP
        } else {
            let job = CompileRequest {
                root: Arc::downgrade(body),
                exact,
                retained,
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
    /// never take this writer lock. The semantic publication lock stays
    /// free until all affected pages have been prepared.
    pub(crate) fn stage<'a>(
        &'a self,
        previous: &Self,
        changes: &Changes,
        cancel: &CancellationToken,
    ) -> Result<Option<Commit<'a>>, JitPreparationError> {
        let current = self.cursor.current.lock().expect("JIT publication");
        if !current.ptr_eq(&Arc::downgrade(&previous.state)) {
            // The semantic predecessor check rejects a concurrent patch.
            return Ok(None);
        }
        let (next, reset) = changes
            .apply((*previous.state.read()).clone(), cancel)
            .map_err(|_| JitPreparationError::Cancelled)?;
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
        *self.current = Arc::downgrade(self.state);
    }

    pub(crate) fn finish(self) {
        drop(self.current);
        for body in self.reset.retained.iter().filter_map(Weak::upgrade) {
            body.hot.as_ref().unwrap().store(LOOP, Ordering::Relaxed);
        }
        for body in self.reset.active {
            if let Some(hot) = body.hot.as_ref() {
                hot.store(LOOP, Ordering::Relaxed);
            }
            body.sample.store(LOOP, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Reset {
    active: Vec<Arc<Body>>,
    retained: Vec<Weak<Body>>,
}

impl CompileRequest {
    fn counter<'a>(&self, root: &'a Body) -> &'a AtomicU8 {
        if self.retained {
            root.hot.as_ref().unwrap()
        } else {
            &root.sample
        }
    }

    fn decline(&self, state: &Arc<State>, cutoff: u64) {
        if let Some(root) = self.root.upgrade() {
            root.retry(
                Retry::Declined(Arc::downgrade(state), cutoff),
                self.counter(&root),
            );
        }
    }

    fn run(self, backend: &dyn JitPreparation, clock: &AtomicU64) {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
        let cancel = CancellationToken::default();
        let selection = {
            let (Some(cursor), Some(root)) = (self.target.upgrade(), self.root.upgrade()) else {
                return;
            };
            let Some(state) = cursor.current.lock().expect("destination").upgrade() else {
                return;
            };
            let snapshot = state.read();
            if !snapshot.admits(&root) {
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
                || root.waiting(&state, snapshot.cutoff, self.retained, text, tables)
            {
                cursor.reclaim(&state, &snapshot, clock);
                self.counter(&root).store(LOOP, Ordering::Relaxed);
                return state.fail("tiered image budget reached");
            }
            let revision = match state.revision.get() {
                Some(owner) => {
                    let Some(revision) = owner.upgrade() else {
                        self.counter(&root).store(LOOP, Ordering::Relaxed);
                        return;
                    };
                    Some(revision)
                }
                None => None,
            };
            let program = revision.as_ref().map(|revision| &revision.code);
            let selected = if self.retained {
                if snapshot.has_rebound(&root) {
                    return;
                }
                let selection = Selection::retained(&snapshot, &root, program);
                if selection.is_none() {
                    self.decline(&state, snapshot.cutoff);
                }
                Ok(selection)
            } else if snapshot.matches(&root) {
                Selection::new(&snapshot, &root, program)
            } else if self.exact && snapshot.general(&root).is_none() {
                Ok(Selection::detached(&snapshot, &root))
            } else {
                // A request queued before retirement has no live ordinary
                // destination. An escaping computation can request it again.
                root.sample.store(LOOP, Ordering::Relaxed);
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
            selection
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            CompileInput {
                bodies: &selection.bodies,
                slots: selection.slots,
                required: None,
            }
            .compile(backend, &cancel)
        }));
        let Some(cursor) = self.target.upgrade() else {
            return;
        };
        cursor.active.lock().expect("worker cancellation").take();
        let result = match result {
            _ if cancel.check().is_err() => Err("tiered compilation cancelled".to_owned()),
            Err(_) => Err("tiered compiler panicked".to_owned()),
            Ok(Err(error)) => Err(error.to_string()),
            Ok(Ok(image)) if image.entry(0).is_some() => Ok(image),
            Ok(Ok(_)) => Err("no native entry for selected body".to_owned()),
        };
        let current = cursor.current.lock().expect("publication");
        let Some(state) = current.upgrade() else {
            return;
        };
        let previous = state.read();
        if selection.stale(&previous) {
            selection.retry();
            return;
        }
        // Do not keep interpreter code alive during compilation. Pin only
        // the admitted exact destination through publication.
        let _owner = if selection.retained {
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
        let fail = |reason: &str| {
            if self.retained {
                self.decline(&state, previous.cutoff);
            } else {
                for body in selection.selected.iter().filter_map(Weak::upgrade) {
                    if previous.general(&body).is_some() {
                        // The exact general entry already implements a
                        // standalone retry. Preserve its projection for a
                        // later activation with different dependencies.
                        body.retry(
                            Retry::Declined(Arc::downgrade(&state), previous.cutoff),
                            &body.sample,
                        );
                    } else if selection.grouped() {
                        body.retry(Retry::Alone, &body.sample);
                    } else {
                        body.sample.store(SKIP, Ordering::Relaxed);
                    }
                }
            }
            state.fail(reason);
        };
        let image = match result {
            Ok(image) => image,
            Err(reason) => return fail(&reason),
        };
        // Only the backend can certify the final caller under zero credit.
        if self.retained
            && !image
                .entry(0)
                .expect("validated worker entry")
                .allows_retained_current()
        {
            self.decline(&state, previous.cutoff);
            return;
        }
        let Some(generation) = clock.load(Ordering::Relaxed).checked_add(1) else {
            return fail("tiered publication counter exhausted");
        };
        let mut batch = CompileResult::new(image, selection.origins.clone(), generation);
        if !selection.borrowed.is_empty() {
            batch.published = selection.selected.len();
        }
        // Temporary pressure does not invalidate a projection. Avoid
        // invoking the backend again until there is room for the observed
        // single-body cost. A smaller independent batch may still fit.
        let text = batch.text;
        let tables = batch.table_bytes();
        let postpone = |reason: &str, growth: usize| {
            if (!selection.retained && selection.grouped())
                || text > state.text_limit
                || tables > state.table_limit
            {
                return fail(reason);
            }
            if let Some(root) = self.root.upgrade() {
                let cost = Pressure {
                    state: Arc::downgrade(&state),
                    cutoff: previous.cutoff,
                    retained: self.retained,
                    text,
                    tables: tables.saturating_add(growth),
                };
                root.retry(Retry::Waiting(Box::new(cost)), self.counter(&root));
            }
            state.fail(reason);
        };
        let batch = match batch.charge(&cursor.live, &state) {
            Ok(batch) => batch,
            Err(reason) => return postpone(reason, 0),
        };
        let mut next = (*previous).clone();
        let exact = if selection.retained {
            let Some(root) = self.root.upgrade() else {
                return;
            };
            if self.retained {
                next.retained.install(&root, &batch);
            } else {
                next.index.put(
                    &root,
                    MachineCode {
                        batch: batch.clone(),
                        local: 0,
                    },
                    false,
                );
                next.index.detached += 1;
            }
            Some(root)
        } else {
            if let Err(reason) = next.install(&batch, &cancel) {
                return fail(reason);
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
            return postpone("tiered table budget reached", growth);
        }
        next.cutoff = generation;
        if let Some(body) = exact {
            if !self.retained
                && let Some(hot) = body.hot.as_ref()
            {
                hot.store(LOOP, Ordering::Relaxed);
            }
        } else {
            for body in selection.selected.iter().filter_map(Weak::upgrade) {
                if next.current(body.address).is_none() {
                    // An optional sibling may have been omitted even though
                    // the selected root received a valid entry.
                    body.retry(Retry::Alone, &body.sample);
                }
            }
        }
        *state.latest.lock().expect("worker publication") = Arc::new(next);
        clock.store(generation, Ordering::Release);
        drop(current);
    }
}

impl CompileResult {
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
        let changes =
            Changes::prepare(bodies.len(), vec![], bodies, (0, &[]), None, &cancel).unwrap();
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
