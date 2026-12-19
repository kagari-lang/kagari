//! A queue serializes background compilation. The lease owns ordinary
//! batches and the adopted image owns retained batches. Neither a queued
//! nor a compiling job keeps its publication alive.
use std::{
    cmp::Reverse,
    fmt, mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::Builder,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitBody, JitImage, JitInstruction, ScalarTerminator};

use self::index::Entries;
use super::{Exports, JitPreparation, JitPreparationError, PublishedJit, TieredStats};

mod index;

#[cfg(test)]
mod tests;

const QUEUE: usize = 8;
const BODY_LIMIT: usize = 128;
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
    sender: SyncSender<Job>,
    waiting: Arc<AtomicUsize>,
    published: Arc<AtomicU64>,
}

struct Job {
    waiting: Arc<AtomicUsize>,
    target: Weak<State>,
    root: usize,
}

impl Queue {
    fn channel(capacity: usize) -> (Self, Receiver<Job>) {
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
fn rank_ready(first: Job, receiver: &Receiver<Job>, ready: &mut Vec<(u8, Job)>) {
    ready.push((0, first));
    ready.extend(receiver.try_iter().map(|job| (0, job)));
    if ready.len() > 1 {
        for (score, job) in &mut *ready {
            if let Some(state) = job.target.upgrade() {
                *score = state.slots[job.root]
                    .load(Ordering::Relaxed)
                    .saturating_sub(QUEUED);
            }
        }
        ready.sort_by_key(|(score, _)| Reverse(*score));
    }
}

pub(crate) struct Tiered {
    queue: Queue,
    state: Arc<State>,
}

/// Native visibility for one adopted image. A different destination can
/// advance the worker while this image still has no eligible entry.
pub(crate) struct View {
    observed: u64,
    pub(crate) cutoff: u64,
    pub(crate) exports: Option<Arc<Exports>>,
}

struct State {
    // An adopted leaf may be expanded in more than one retained root.
    shared: usize,
    inputs: Mutex<Inputs>,
    slots: Box<[AtomicU8]>,
    index: Entries,
    latest: Mutex<Snapshot>,
    #[cfg(test)]
    captures: AtomicUsize,
    text_limit: usize,
    table_limit: usize,
    error: OnceLock<String>,
}

/// Ordinary edges in instruction order. The worker copies a loop only
/// on demand, and only while the defining code is still live.
#[derive(Debug)]
pub(crate) struct Rebinding {
    source: Weak<JitBody>,
    targets: Vec<usize>,
}

impl Rebinding {
    pub(crate) fn new(source: &Arc<JitBody>, targets: Vec<usize>) -> Self {
        Self {
            source: Arc::downgrade(source),
            targets,
        }
    }

    fn materialize(&self, index: usize, work: &mut usize) -> Option<JitBody> {
        let source = self.source.upgrade()?;
        *work = charge(&source, *work)?;
        let mut body = (*source).clone();
        let mut targets = self.targets.iter().copied();
        for block in &mut body.blocks {
            if let ScalarTerminator::Select(table) = &mut block.terminator {
                table.site.0 = index;
            }
            for op in &mut block.instructions {
                if let JitInstruction::Direct(site) = op {
                    site.target = targets.next().expect("linked ordinary edge");
                }
            }
        }
        Some(body)
    }
}

struct Inputs {
    retained: Vec<Option<Rebinding>>,
    remaining: Vec<Option<JitBody>>,
    active: Option<CancellationToken>,
}

#[derive(Clone, Default)]
struct Snapshot {
    exports: Option<Arc<Exports>>,
    batches: usize,
    entries: usize,
    text: usize,
    indexed_bytes: usize,
}

impl Snapshot {
    fn table_bytes(&self) -> usize {
        self.indexed_bytes
            .saturating_add(self.exports.as_deref().map_or(0, Exports::table_bytes))
    }
}

impl fmt::Debug for Tiered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.stats().fmt(f)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(token) = self
            .inputs
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .take()
        {
            token.cancel();
        }
    }
}

impl Tiered {
    #[cfg(test)]
    pub(crate) fn capture_count(&self) -> usize {
        self.state.captures.load(Ordering::Relaxed)
    }

    pub(crate) fn new(queue: Queue, bodies: Vec<Option<JitBody>>) -> Self {
        Self::with_retained(queue, bodies, Vec::new())
    }

    pub(crate) fn with_retained(
        queue: Queue,
        bodies: Vec<Option<JitBody>>,
        roots: Vec<Rebinding>,
    ) -> Self {
        let shared = if roots.is_empty() { 0 } else { bodies.len() };
        let slots = bodies
            .iter()
            .map(|body| {
                let count = match body {
                    None => SKIP,
                    Some(body) if body.has_loop() => LOOP,
                    Some(_) => COLD,
                };
                AtomicU8::new(count)
            })
            .chain(roots.iter().map(|_| AtomicU8::new(LOOP)))
            .collect();
        Self {
            queue,
            state: Arc::new(State {
                shared,
                slots,
                index: Entries::new(bodies.len() + roots.len()),
                inputs: Mutex::new(Inputs {
                    remaining: bodies,
                    retained: roots.into_iter().map(Some).collect(),
                    active: None,
                }),
                latest: Mutex::default(),
                #[cfg(test)]
                captures: AtomicUsize::default(),
                text_limit: TEXT_LIMIT,
                table_limit: TABLE_LIMIT,
                error: OnceLock::new(),
            }),
        }
    }

    /// Sample fresh drives and retained entries. Lost samples under contention are
    /// harmless. Exactly one successful decrement to zero enqueues a root.
    pub(crate) fn sample(&self, root: usize) {
        let slot = &self.state.slots[root];
        let n = slot.load(Ordering::Relaxed);
        if (QUEUED..u8::MAX).contains(&n) {
            let _ = slot.compare_exchange(n, n + 1, Ordering::Relaxed, Ordering::Relaxed);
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
        // Count drained but unstarted jobs against the same queue budget.
        // A failed reservation retries after another short sample window.
        let next = if self.queue.waiting.fetch_add(1, Ordering::Relaxed) >= QUEUE {
            LOOP
        } else {
            let job = Job {
                root,
                target: Arc::downgrade(&self.state),
                waiting: self.queue.waiting.clone(),
            };
            match self.queue.sender.try_send(job) {
                Ok(()) => QUEUED,
                Err(TrySendError::Full(_)) => LOOP,
                Err(TrySendError::Disconnected(_)) => {
                    self.state.fail("compiler disconnected");
                    SKIP
                }
            }
        };
        if next != QUEUED {
            self.queue.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        // A worker may already have selected this body as a dependency.
        let _ = slot.compare_exchange(REQUESTED, next, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub(crate) fn shared(&self) -> usize {
        self.state.shared
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.queue.published.load(Ordering::Acquire)
    }

    /// The actor clears the cached view when adopting a different root.
    /// Only the sample before capture can authorize reuse. A publication
    /// racing with capture will therefore be noticed at the next boundary.
    pub(crate) fn refresh(&self, cached: &mut Option<View>) {
        let observed = self.epoch();
        if cached.as_ref().is_none_or(|view| view.observed != observed) {
            *cached = Some(self.capture(observed));
        }
    }

    fn capture(&self, observed: u64) -> View {
        let latest = self.state.latest.lock().expect("tiered publication");
        #[cfg(test)]
        self.state.captures.fetch_add(1, Ordering::Relaxed);
        // A nonempty directory and the visibility of its entries must
        // refer to the same publication, even if the worker won the lock.
        View {
            observed,
            cutoff: if latest.exports.is_some() {
                self.epoch()
            } else {
                0
            },
            exports: latest.exports.clone(),
        }
    }

    pub(crate) fn image(&self, index: usize, epoch: u64) -> Option<&JitImage> {
        self.state.index.get(index, epoch)
    }

    pub(crate) fn code_bytes(&self) -> usize {
        self.state.latest.lock().expect("tiered publication").text
    }

    pub(crate) fn stats(&self) -> TieredStats {
        let latest = self.state.latest.lock().expect("tiered publication");
        TieredStats {
            first_error: self.state.error.get().cloned(),
            batches: latest.batches,
            entries: latest.entries,
            code_bytes: latest.text,
            table_bytes: latest.table_bytes(),
        }
    }
}

impl State {
    fn fail(&self, message: &str) {
        self.error
            .get_or_init(|| message.chars().take(256).collect());
    }

    // Only the worker retires inputs. Requests already in flight will
    // find no projection. Published slots have already left this vector.
    fn retire(&self, inputs: &mut Inputs) {
        let mut skipped = false;
        for (slot, root) in self.slots[self.shared..]
            .iter()
            .zip(mem::take(&mut inputs.retained))
        {
            if root.is_some() {
                slot.store(SKIP, Ordering::Relaxed);
                skipped = true;
            }
        }
        for (slot, body) in self
            .slots
            .iter()
            .zip(mem::take(&mut inputs.remaining))
            .skip(self.shared)
        {
            if body.is_some() {
                slot.store(SKIP, Ordering::Relaxed);
                skipped = true;
            }
        }
        if skipped {
            self.fail("tiered image budget reached");
        }
    }

    fn select(&self, root: usize) -> Option<Batch> {
        let mut inputs = self.inputs.lock().expect("private compilation inputs");
        // Preserve the wire indices used by direct imports. Missing edges
        // already have a complete, verified Runtime fallback.
        let mut bodies: Vec<_> = (0..self.slots.len()).map(|_| None).collect();
        let mut work = WORK_LIMIT;
        let mut selected = Vec::new();
        let mut pending = if self.shared == 0 {
            inputs.remaining.get(root)?.as_ref()?;
            vec![root]
        } else {
            let request = inputs.retained.get_mut(root - self.shared)?.take()?;
            let Some(caller) = request.materialize(root, &mut work) else {
                self.slots[root].store(SKIP, Ordering::Relaxed);
                return None;
            };
            self.slots[root].store(SKIP, Ordering::Relaxed);
            bodies[root] = Some(caller);
            selected.push(root);
            request.targets
        };
        let input = &mut inputs.remaining;
        let mut count = selected.len();
        while let Some(i) = pending.pop() {
            if count == BODY_LIMIT {
                break;
            }
            if bodies[i].is_some() {
                continue;
            }
            let Some(body) = input[i].as_ref() else {
                continue;
            };
            let Some(left) = charge(body, work) else {
                if i == root {
                    self.slots[i].store(SKIP, Ordering::Relaxed);
                    input[i].take();
                    self.fail("tiered root exceeds the work budget");
                }
                continue;
            };
            work = left;
            count += 1;
            if i < self.shared {
                bodies[i] = input[i].clone();
                continue;
            }
            // A matching signature alone is not a hotness signal. A
            // dynamic site does not request its possible targets.
            for op in body.blocks.iter().flat_map(|b| &b.instructions) {
                if let JitInstruction::Direct(site) = op {
                    pending.push(site.target);
                }
            }
            selected.push(i);
            bodies[i] = input[i].take();
            self.slots[i].store(SKIP, Ordering::Relaxed);
        }
        if self.shared != 0 && inputs.retained.iter().all(Option::is_none) {
            inputs.remaining.clear();
        }
        if selected.is_empty() {
            return None;
        }
        let cancel = CancellationToken::default();
        inputs.active = Some(cancel.clone());
        Some(Batch {
            bodies,
            selected,
            cancel,
        })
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

struct Batch {
    bodies: Vec<Option<JitBody>>,
    selected: Vec<usize>,
    cancel: CancellationToken,
}

impl Job {
    fn run(self, backend: &dyn JitPreparation, clock: &AtomicU64) {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
        let Some(batch) = self
            .target
            .upgrade()
            .and_then(|state| state.select(self.root))
        else {
            return;
        };
        // No strong reference to State spans the compile. Job input contains
        // only owned projection facts, never installed addresses or an actor.
        let result = catch_unwind(AssertUnwindSafe(|| {
            backend.prepare(&batch.bodies, &batch.cancel)
        }));
        let Some(state) = self.target.upgrade() else {
            return;
        };
        state
            .inputs
            .lock()
            .expect("private compilation inputs")
            .active
            .take();
        let previous = state.latest.lock().expect("tiered publication").clone();
        let result = result.map(|outcome| {
            outcome.and_then(|image| {
                PublishedJit::link(
                    image,
                    &batch.bodies,
                    previous.exports.as_deref(),
                    &batch.cancel,
                )
            })
        });
        let failure = match result {
            _ if batch.cancel.check().is_err() => "tiered compilation cancelled".to_owned(),
            Ok(Ok(code)) if code.image.entry(self.root).is_none() => {
                "no native entry for selected body".to_owned()
            }
            Ok(Ok(code)) => match state.publish(previous, code, &batch.selected, clock) {
                Ok(()) => return,
                Err(reason) => reason.to_owned(),
            },
            Ok(Err(error)) => error.to_string(),
            Err(_) => "tiered compiler panicked".to_owned(),
        };
        state.fail(&failure);
    }
}

impl State {
    // This worker is the only writer to the clock and to each destination.
    // Stage all fallible work before filling any single-assignment slot.
    fn publish(
        &self,
        previous: Snapshot,
        code: PublishedJit,
        selected: &[usize],
        clock: &AtomicU64,
    ) -> Result<(), &'static str> {
        let generation = clock
            .load(Ordering::Relaxed)
            .checked_add(1)
            .ok_or("tiered publication counter exhausted")?;
        let image = code.image.into_sparse();
        let text = previous.text.saturating_add(image.code_bytes());
        if text > self.text_limit {
            return Err("tiered text budget reached");
        }
        let mut wires: Vec<_> = selected
            .iter()
            .copied()
            .filter(|&wire| image.entry(wire).is_some())
            .collect();
        wires.sort_unstable();
        let next = Snapshot {
            batches: previous.batches + 1,
            entries: previous.entries + wires.len(),
            text,
            indexed_bytes: previous
                .indexed_bytes
                .saturating_add(
                    self.index
                        .additional_bytes(&wires, &image, previous.batches == 0),
                ),
            exports: Some(Arc::new(code.exports)),
        };
        let tables = next.table_bytes();
        if tables > self.table_limit {
            return Err("tiered table budget reached");
        }
        self.index.install(&wires, generation, image);
        {
            let mut latest = self.latest.lock().expect("tiered publication");
            *latest = next;
            clock.store(generation, Ordering::Release);
        }
        if text == self.text_limit || tables == self.table_limit {
            self.retire(&mut self.inputs.lock().expect("private compilation inputs"));
        }
        Ok(())
    }
}
