//! A queue serializes background compilation. The lease owns ordinary
//! batches and the adopted image owns retained batches. Neither a queued
//! nor a compiling job keeps its publication alive.
use std::{
    fmt, mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::Builder,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    JitBody, JitEntry, JitImage, JitInstruction, JitLeafBinding, ScalarTerminator,
};

use super::{JitPreparation, JitPreparationError, PublishedJit, TieredStats};

#[cfg(test)]
mod tests;

const QUEUE: usize = 8;
const BATCHES: usize = 16;
const BODY_LIMIT: usize = 128;
const WORK_LIMIT: usize = 8192;
const TEXT_LIMIT: usize = 8 << 20;
const TABLE_LIMIT: usize = 8 << 20;

// One byte per wire body. A positive countdown transitions once to a
// request, then a stable batch index. Only the worker consumes projections.
const REQUESTED: u8 = 0;
const COLD: u8 = 64;
const LOOP: u8 = 8;
const SKIP: u8 = COLD + 1;
const READY: u8 = SKIP + 1;

#[derive(Clone, Debug)]
pub(crate) struct Queue {
    sender: SyncSender<Job>,
    published: Arc<AtomicU64>,
}

struct Job {
    target: Weak<State>,
    root: usize,
}

impl Queue {
    pub(crate) fn start(backend: Arc<dyn JitPreparation>) -> Result<Self, JitPreparationError> {
        let (send, recv) = mpsc::sync_channel::<Job>(QUEUE);
        let published = Arc::new(AtomicU64::new(0));
        let clock = published.clone();
        // Dropping the last sender disconnects the worker. Never wait for a
        // compiler while dropping a lease or holding a publication lock.
        Builder::new()
            .name("kagari-jit".into())
            .spawn(move || {
                for job in recv {
                    job.run(backend.as_ref(), &clock);
                }
            })
            .map_err(|e| JitPreparationError::Compile(e.to_string()))?;
        Ok(Self {
            sender: send,
            published,
        })
    }
}

pub(crate) struct Tiered {
    queue: Queue,
    state: Arc<State>,
}

struct State {
    // An adopted leaf may be expanded in more than one retained root.
    shared: usize,
    inputs: Mutex<Inputs>,
    slots: Box<[AtomicU8]>,
    images: [OnceLock<Installed>; BATCHES],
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

struct Installed {
    generation: u64,
    text: usize,
    entries: usize,
    code: PublishedJit,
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
                inputs: Mutex::new(Inputs {
                    remaining: bodies,
                    retained: roots.into_iter().map(Some).collect(),
                    active: None,
                }),
                images: Default::default(),
                error: OnceLock::new(),
            }),
        }
    }

    /// Sample fresh drives and retained entries. Lost samples under contention are
    /// harmless. Exactly one successful decrement to zero enqueues a root.
    pub(crate) fn sample(&self, root: usize) {
        let slot = &self.state.slots[root];
        let n = slot.load(Ordering::Relaxed);
        if !(1..=COLD).contains(&n)
            || slot
                .compare_exchange(n, n - 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            || n != 1
        {
            return;
        }
        let job = Job {
            root,
            target: Arc::downgrade(&self.state),
        };
        if let Err(e) = self.queue.sender.try_send(job) {
            let next = match e {
                TrySendError::Full(_) => LOOP,
                TrySendError::Disconnected(_) => {
                    self.state.fail("compiler disconnected");
                    SKIP
                }
            };
            // A previous job may already have published this dependency.
            let _ = slot.compare_exchange(REQUESTED, next, Ordering::Relaxed, Ordering::Relaxed);
        }
    }

    pub(crate) fn worker(&self) -> Queue {
        self.queue.clone()
    }

    pub(crate) fn shared(&self) -> usize {
        self.state.shared
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.queue.published.load(Ordering::Acquire)
    }

    /// Publication order is shared by all products using this worker.
    /// Use zero for a cold image to keep its interpreter fast paths.
    pub(crate) fn snapshot(&self) -> (u64, usize) {
        let epoch = self.epoch();
        let mut snapshot = (0, 0);
        for (index, slot) in self.state.images.iter().enumerate() {
            let Some(batch) = slot.get() else { break };
            if batch.generation > epoch {
                break;
            }
            snapshot = (epoch, index);
        }
        snapshot
    }

    pub(crate) fn publication(&self, batch: usize) -> &PublishedJit {
        &self.state.images[batch]
            .get()
            .expect("published batch")
            .code
    }

    pub(crate) fn image(&self, index: usize, epoch: u64) -> Option<&JitImage> {
        let batch = self
            .state
            .slots
            .get(index)?
            .load(Ordering::Acquire)
            .checked_sub(READY)?;
        let installed = self.state.images[usize::from(batch)].get()?;
        (installed.generation <= epoch).then_some(&installed.code.image)
    }

    fn published(&self) -> impl Iterator<Item = &Installed> {
        let epoch = self.epoch();
        self.state
            .images
            .iter()
            .filter_map(OnceLock::get)
            .filter(move |batch| batch.generation <= epoch)
    }

    pub(crate) fn code_bytes(&self) -> usize {
        self.published().map(|batch| batch.text).sum()
    }

    pub(crate) fn stats(&self) -> TieredStats {
        let mut stats = TieredStats {
            first_error: self.state.error.get().cloned(),
            ..TieredStats::default()
        };
        for batch in self.published() {
            stats.batches += 1;
            stats.entries += batch.entries;
            stats.code_bytes += batch.text;
        }
        stats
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

    fn exhausted(&self, count: usize, text_left: usize) -> bool {
        let table = self
            .slots
            .len()
            .saturating_mul(size_of::<Option<JitEntry>>() + size_of::<JitLeafBinding>())
            .saturating_add(size_of::<JitLeafBinding>());
        count >= BATCHES || text_left == 0 || table.saturating_mul(count + 1) > TABLE_LIMIT
    }

    fn select(&self, root: usize) -> Option<Batch> {
        let mut inputs = self.inputs.lock().expect("private compilation inputs");

        let mut text_left = TEXT_LIMIT;
        let mut index = 0;
        for batch in self.images.iter().filter_map(OnceLock::get) {
            text_left -= batch.text;
            index += 1;
        }
        if self.exhausted(index, text_left) {
            self.retire(&mut inputs);
            return None;
        }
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
            self.slots[i].store(REQUESTED, Ordering::Relaxed);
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
            index,
            text_left,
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
            JitInstruction::Dispatch(group) => rest.checked_sub(group.len()),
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
    index: usize,
    text_left: usize,
    cancel: CancellationToken,
}

impl Job {
    fn run(self, backend: &dyn JitPreparation, clock: &AtomicU64) {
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
        let generation = clock.load(Ordering::Relaxed).checked_add(1);
        let previous = batch
            .index
            .checked_sub(1)
            .map(|index| &state.images[index].get().expect("preceding batch").code);
        let result = result.map(|outcome| {
            outcome
                .and_then(|image| PublishedJit::link(image, &batch.bodies, previous, &batch.cancel))
        });
        let failure = match result {
            _ if batch.cancel.check().is_err() => "tiered compilation cancelled".to_owned(),
            _ if generation.is_none() => "tiered publication counter exhausted".to_owned(),
            Ok(Ok(code)) if code.image.entry(self.root).is_none() => {
                "no native entry for selected body".to_owned()
            }
            Ok(Ok(code)) => {
                let text = code.image.code_bytes();
                if let Some(left) = batch.text_left.checked_sub(text) {
                    let generation = generation.expect("checked publication counter");
                    let installed = state.images[batch.index].get_or_init(|| Installed {
                        generation,
                        text,
                        entries: code.image.entry_count(),
                        code,
                    });
                    for i in batch.selected {
                        let value = if installed.code.image.entry(i).is_some() {
                            READY + batch.index as u8
                        } else {
                            SKIP
                        };
                        state.slots[i].store(value, Ordering::Release);
                    }
                    // Commit all choices before a new activation sees this batch.
                    clock.store(generation, Ordering::Release);
                    if state.exhausted(batch.index + 1, left) {
                        state.retire(&mut state.inputs.lock().expect("private compilation inputs"));
                    }
                    return;
                }
                // A smaller batch may still fit.
                "tiered text budget reached".to_owned()
            }
            Ok(Err(error)) => error.to_string(),
            Err(_) => "tiered compiler panicked".to_owned(),
        };
        state.fail(&failure);
        for i in batch.selected {
            state.slots[i].store(SKIP, Ordering::Release);
        }
    }
}
