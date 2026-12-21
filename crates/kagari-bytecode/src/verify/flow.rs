use super::{
    Budget, Rule, VerifyError, allocate, charge,
    operands::{Operands, Slot},
    origins::{WatchWord, Watches},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::{collections::VecDeque, mem::size_of, ops::Range, sync::Arc};

// Cap snapshots per function; the shared work budget also bounds repeated joins.
const MAX_STATE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Effect {
    pub reads: [Option<u32>; 3],
    pub write: Option<u32>,
    /// A fused operation may retain an independently typed intermediate result.
    pub temporary_write: Option<u32>,
    pub window: Window,
}

pub(super) struct WindowInputs {
    /// Applied view selected by an interface consumer. Zero keeps the receiver view.
    pub ancestor: u16,
    pub counts: [u16; 2],
    pub bases: [u16; 2],
    pub slots: Inputs,
}

pub(super) enum Inputs {
    Run {
        first: u32,
        count: u32,
        ty: u32,
    },
    Ordered {
        offsets: [u32; 2],
        rows: Arc<[(Slot, u32)]>,
    },
}

impl Inputs {
    fn iter(&self) -> impl ExactSizeIterator<Item = (u32, u32)> {
        let len = match self {
            Self::Run { count, .. } => *count as usize,
            Self::Ordered { rows, .. } => rows.len(),
        };
        (0..len).map(|i| match self {
            Self::Run { first, ty, .. } => (first + i as u32, *ty),
            Self::Ordered { rows, offsets } => {
                let (slot, ty) = rows[i];
                let pos = match slot {
                    Slot::Root(n) => offsets[0] + u32::from(n),
                    Slot::Scalar(n) => offsets[1] + u32::from(n),
                };
                (pos, ty)
            }
        })
    }
}

#[derive(Default)]
pub(super) enum Window {
    #[default]
    Unchanged,
    Move {
        reference: bool,
        slot: u32,
        ty: u32,
    },
    Consume {
        inputs: WindowInputs,
        mismatch: &'static str,
    },
    /// Reference array inputs occupying an initialized range of locals.
    LocalRefs(Range<u32>),
    Clean(&'static str),
}

impl Effect {
    pub(super) fn local_reads(
        &self,
        budget: &mut Budget<'_>,
    ) -> Result<impl Iterator<Item = u32>, VerifyError> {
        let run = match &self.window {
            Window::LocalRefs(range) => {
                budget.work(range.len())?;
                range.clone()
            }
            _ => 0..0,
        };
        Ok(self.reads.into_iter().flatten().chain(run))
    }
}

/// Present only for a table with parallel arms. Each use has its
/// own resolved targets in first-occurrence order, default first.
#[derive(Debug)]
pub(super) struct ArmOrder {
    pub order: Vec<u32>,
    pub counts: Vec<usize>,
}

pub(super) struct Switch {
    pub targets: Vec<usize>,
    pub repeats: Option<Arc<ArmOrder>>,
}

pub(super) enum Control {
    Next,
    Stop,
    Jump(usize),
    Branch(usize),
    BackEdge { target: usize, fallthrough: bool },
    Switch(Box<Switch>),
}

impl Control {
    pub(super) fn successors(&self, next: usize) -> impl Iterator<Item = usize> + '_ {
        let (first, second, rest): (_, _, &[_]) = match self {
            Self::Next => (Some(next), None, &[]),
            Self::Stop => (None, None, &[]),
            Self::Jump(target) => (Some(*target), None, &[]),
            Self::Branch(target) => (Some(next), Some(*target), &[]),
            Self::BackEdge {
                target,
                fallthrough,
            } => (fallthrough.then_some(next), Some(*target), &[]),
            Self::Switch(site) => (None, None, &site.targets),
        };
        first.into_iter().chain(second).chain(rest.iter().copied())
    }

    pub(super) fn falls_through(&self) -> bool {
        matches!(
            self,
            Self::Next
                | Self::Branch(_)
                | Self::BackEdge {
                    fallthrough: true,
                    ..
                }
        )
    }
}

pub(super) struct Step {
    pub pc: u32,
    pub effect: Effect,
    pub control: Control,
    pub watch: u32,
}

struct State {
    initialized: Vec<u64>,
    window: Vec<u32>,
    written: Vec<u32>,
    // Some(0) still carries scalar writes. A lost type proof does not clean a root.
    staged_refs: Option<u32>,
}

struct Snapshot {
    initialized: Vec<u64>,
    definite: Vec<(u32, u32)>,
    staged_refs: Option<u32>,
}

fn storage<T>(len: usize, left: &mut usize) -> Result<Vec<T>, VerifyError> {
    const LIMIT: &str = "flow state memory per function";
    let bytes = len
        .checked_mul(size_of::<T>())
        .ok_or(VerifyError::Limit(LIMIT))?;
    charge(left, bytes, LIMIT)?;
    let values = allocate::<T>(len, LIMIT)?;
    charge(left, (values.capacity() - len) * size_of::<T>(), LIMIT)?;
    Ok(values)
}

impl Snapshot {
    fn capture(state: &State, left: &mut usize) -> Result<Self, VerifyError> {
        let mut initialized = storage(state.initialized.len(), left)?;
        initialized.extend_from_slice(&state.initialized);
        let mut definite = storage(state.written.len(), left)?;
        definite.extend(
            state
                .written
                .iter()
                .map(|&slot| (slot, state.window[slot as usize])),
        );
        Ok(Self {
            initialized,
            definite,
            staged_refs: state.staged_refs,
        })
    }

    fn join(&mut self, incoming: &State) -> bool {
        let mut changed = incoming.staged_refs > self.staged_refs;
        self.staged_refs = self.staged_refs.max(incoming.staged_refs);
        for (stored, incoming) in self.initialized.iter_mut().zip(&incoming.initialized) {
            let joined = *stored & incoming;
            changed |= joined != *stored;
            *stored = joined;
        }
        let before = self.definite.len();
        self.definite
            .retain(|&(slot, ty)| incoming.window[slot as usize] == ty);
        changed || before != self.definite.len()
    }
}

impl State {
    fn stage(&mut self, slot: u32, ty: u32) {
        let value = &mut self.window[slot as usize];
        if *value == 0 {
            self.written.push(slot);
        }
        *value = ty;
    }

    fn reset(&mut self) {
        for slot in self.written.drain(..) {
            self.window[slot as usize] = 0;
        }
        self.staged_refs = None;
    }

    fn restore(&mut self, snapshot: &Snapshot) {
        self.reset();
        self.initialized.copy_from_slice(&snapshot.initialized);
        for &(slot, ty) in &snapshot.definite {
            self.stage(slot, ty);
        }
        self.staged_refs = snapshot.staged_refs;
    }

    fn initialize(&mut self, local: u32) {
        self.initialized[local as usize / 64] |= 1 << (local % 64);
    }

    fn apply(&mut self, effect: &Effect, budget: &mut Budget<'_>) -> Result<(), VerifyError> {
        budget.check()?;
        for local in effect.local_reads(budget)? {
            Rule::Flow.require(
                self.initialized[local as usize / 64] & (1 << (local % 64)) != 0,
                "read of uninitialized local",
            )?;
        }
        match &effect.window {
            Window::Unchanged => {}
            Window::Move {
                reference,
                slot,
                ty,
            } => {
                self.stage(*slot, *ty);
                // Reference slots precede scalar slots in the verifier window.
                let end = if *reference { *slot + 1 } else { 0 };
                self.staged_refs = self.staged_refs.max(Some(end));
            }
            Window::Consume { inputs, mismatch } => {
                budget.work(inputs.slots.iter().len())?;
                for (slot, ty) in inputs.slots.iter() {
                    Rule::Flow.require(self.window[slot as usize] == ty, mismatch)?;
                }
                self.reset();
            }
            Window::LocalRefs(_) => Rule::Flow.require(
                self.staged_refs.is_none(),
                "dirty window at local array construction",
            )?,
            Window::Clean(reason) => Rule::Flow.require(self.staged_refs.is_none(), reason)?,
        }
        for local in [effect.write, effect.temporary_write].into_iter().flatten() {
            self.initialize(local);
        }
        Ok(())
    }

    fn can_watch(&self, watched: &[WatchWord]) -> bool {
        watched
            .iter()
            .all(|&(word, bits)| bits & !self.initialized[word] == 0)
    }
}

pub(super) fn verify(
    steps: &[Step],
    mut watches: Option<(&Watches, &mut Budget<'_>)>,
    local_count: usize,
    window_count: usize,
    parameters: impl Iterator<Item = u32>,
    budget: &mut Budget<'_>,
) -> Result<(Cfg, bool), VerifyError> {
    // Keep snapshots only at block entrances, not for every sequential instruction.
    let mut leader = allocate(steps.len(), "flow leaders")?;
    leader.resize(steps.len(), false);
    leader[0] = true;
    for (index, step) in steps.iter().enumerate() {
        budget.check()?;
        if !matches!(step.control, Control::Next) {
            let next = index + 1;
            if next < steps.len() {
                leader[next] = true;
            }
            for successor in step.control.successors(next) {
                leader[successor] = true;
            }
        }
    }
    let mut left = MAX_STATE_BYTES;
    let words = local_count.div_ceil(64);
    let mut state = State {
        initialized: storage(words, &mut left)?,
        window: storage(window_count, &mut left)?,
        written: storage(window_count, &mut left)?,
        staged_refs: None,
    };
    state.initialized.resize(words, 0);
    state.window.resize(window_count, 0);
    for parameter in parameters {
        state.initialize(parameter);
    }
    let initial = Snapshot::capture(&state, &mut left)?;
    let mut cfg = Flow::new(&leader, initial, left)?;
    let mut watch_valid = true;
    while let Some(block) = cfg.pending.pop_front() {
        budget.check()?;
        let entry = &mut cfg.entries[block];
        entry.queued = false;
        let incoming = entry.state.as_ref().unwrap();
        if entry.visited {
            budget
                .work(entry.range.len() + incoming.initialized.len() + incoming.definite.len())?;
            if let Control::Switch(site) = &steps[entry.range.end - 1].control {
                budget.work(site.targets.len())?;
            }
        }
        entry.visited = true;
        state.restore(incoming);
        let range = entry.range.clone();
        for step in &steps[range.clone()] {
            if watch_valid && let Some((watches, budget)) = &mut watches {
                let watched = watches.words(step.watch);
                watch_valid = match budget.work(watched.len()) {
                    Ok(()) => state.can_watch(watched),
                    Err(VerifyError::Limit(_)) => false,
                    Err(error) => return Err(error),
                };
            }
            state
                .apply(&step.effect, budget)
                .map_err(|error| error.at_pc(step.pc as usize))?;
        }
        for successor in steps[range.end - 1].control.successors(range.end) {
            cfg.propagate(cfg.indices[successor], &state, budget)?;
        }
    }
    Ok((cfg.into_cfg(budget)?, watch_valid))
}

#[derive(Default)]
struct Entry {
    range: Range<usize>,
    state: Option<Snapshot>,
    visited: bool,
    queued: bool,
}

struct Flow {
    indices: Vec<usize>,
    entries: Vec<Entry>,
    pending: VecDeque<usize>,
    bytes_left: usize,
}

impl Flow {
    fn new(leaders: &[bool], initial: Snapshot, bytes_left: usize) -> Result<Self, VerifyError> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut indices = allocate(leaders.len(), "flow block indices")?;
        indices.resize(leaders.len(), usize::MAX);
        for (start, _) in leaders.iter().enumerate().filter(|&(_, leader)| *leader) {
            indices[start] = entries.len();
            if let Some(previous) = entries.last_mut() {
                previous.range.end = start;
            }
            entries
                .try_reserve(1)
                .map_err(|_| VerifyError::Limit("flow blocks"))?;
            entries.push(Entry {
                range: start..leaders.len(),
                ..Entry::default()
            });
        }
        entries[0].state = Some(initial);
        entries[0].queued = true;
        Ok(Self {
            indices,
            entries,
            pending: VecDeque::from([0]),
            bytes_left,
        })
    }

    fn into_cfg(self, budget: &Budget<'_>) -> Result<Cfg, VerifyError> {
        let mut blocks = allocate(self.entries.len(), "flow block states")?;
        for entry in self.entries {
            budget.check()?;
            // Even a stage without a definite type can carry a root.
            let staged = entry.state.map(|state| EntryWindow {
                staged_refs: state.staged_refs,
            });
            blocks.push((entry.range, staged));
        }
        Ok(Cfg {
            indices: self.indices,
            blocks,
        })
    }

    fn propagate(
        &mut self,
        target: usize,
        incoming: &State,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let entry = &mut self.entries[target];
        let changed = if let Some(stored) = &mut entry.state {
            budget.work(1 + stored.initialized.len() + stored.definite.len())?;
            stored.join(incoming)
        } else {
            budget.check()?;
            entry.state = Some(Snapshot::capture(incoming, &mut self.bytes_left)?);
            true
        };
        if changed && !entry.queued {
            entry.queued = true;
            self.pending.push_back(target);
        }
        Ok(())
    }
}

pub(super) struct Cfg {
    indices: Vec<usize>,
    blocks: Vec<(Range<usize>, Option<EntryWindow>)>,
}

impl Cfg {
    pub(super) fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub(super) fn block_index(&self, start: usize) -> usize {
        self.indices[start]
    }

    pub(super) fn range(&self, block: usize) -> Range<usize> {
        self.blocks[block].0.clone()
    }

    pub(super) fn blocks(&self) -> impl Iterator<Item = (usize, Range<usize>, bool)> {
        self.blocks
            .iter()
            .enumerate()
            .map(|(block, (range, staged))| (block, range.clone(), staged.is_some()))
    }

    pub(super) fn reachable(&self) -> impl Iterator<Item = (usize, Range<usize>)> {
        self.blocks()
            .filter_map(|(block, range, reachable)| reachable.then_some((block, range)))
    }
}

/// Sealed, reachable control flow in decoded order. All targets are local
/// block indices. Switches retain one edge per distinct destination.
/// Only ordered dispatch and incoming multiplicity need parallel arms.
#[derive(Debug, Clone)]
pub(crate) struct VerifiedFlow {
    /// Incoming reference and scalar prefixes, including captures.
    pub(crate) inputs: [u32; 2],
    pub(crate) operands: Operands,
    blocks: Box<[Block]>,
    targets: Box<[u32]>,
    repeats: Box<[(u32, Arc<ArmOrder>)]>,
}

#[derive(Debug, Clone)]
struct EntryWindow {
    // Some(0) carries only scalar writes. A replaced call must still
    // retire those writes, so keep it distinct from a clean window.
    staged_refs: Option<u32>,
}

#[derive(Debug, Clone)]
struct Block {
    ops: Range<u32>,
    staged: EntryWindow,
    edges: u32,
}

impl Cfg {
    /// Consume the ordinal index after the final verification analysis.
    /// Capture declarations initialize the entry, even when a backedge
    /// targets the very first executable operation.
    pub(super) fn seal(
        mut self,
        steps: &[Step],
        captures: usize,
        inputs: [usize; 2],
        roots: [u32; 2],
        budget: &Budget<'_>,
    ) -> Result<VerifiedFlow, VerifyError> {
        let mut blocks = allocate(self.blocks.len(), "verified flow blocks")?;
        for (range, staged) in self.blocks {
            budget.check()?;
            let Some(staged) = staged else { continue };
            if range.end <= captures {
                continue;
            }
            self.indices[range.start] = blocks.len();
            blocks.push(Block {
                ops: range.start.max(captures) as u32..range.end as u32,
                staged,
                edges: 0,
            });
        }
        let mut targets = Vec::new();
        let mut repeats = Vec::new();
        for block in &mut blocks {
            budget.check()?;
            block.edges = u32::try_from(targets.len())
                .map_err(|_| VerifyError::Limit("verified edge offsets"))?;
            let next = block.ops.end as usize;
            let control = &steps[next - 1].control;
            if let Control::Switch(site) = control
                && let Some(order) = &site.repeats
            {
                repeats
                    .try_reserve(1)
                    .map_err(|_| VerifyError::Limit("parallel switch arms"))?;
                repeats.push(((next - 1) as u32, Arc::clone(order)));
            }
            for ordinal in control.successors(next) {
                budget.check()?;
                targets
                    .try_reserve(1)
                    .map_err(|_| VerifyError::Limit("verified flow edges"))?;
                targets.push(self.indices[ordinal] as u32);
            }
        }
        Ok(VerifiedFlow {
            inputs: inputs.map(|n| n as u32),
            operands: Operands::seal(steps, roots[0], roots[1], budget)?,
            blocks: blocks.into_boxed_slice(),
            targets: targets.into_boxed_slice(),
            repeats: repeats.into_boxed_slice(),
        })
    }
}

impl VerifiedFlow {
    /// Cheap size facts for optional native projection, independent of
    /// verification admission. Both repeated switch edges and unreachable
    /// words cost space in the initial work lists.
    pub(crate) fn exceeded_native_budget(&self) -> Option<&'static str> {
        if self.blocks.len() > 32_768 {
            Some("blocks")
        } else if self
            .repeats
            .iter()
            .fold(self.targets.len(), |n, (_, shape)| {
                n.saturating_add(shape.order.len() - shape.counts.len())
            })
            > 262_144
        {
            Some("edges")
        } else if self.operands.operations.len() > 131_072 {
            Some("operations")
        } else if !self.operands.native_ranges_fit() {
            Some("operand expansion")
        } else {
            None
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.blocks.len()
    }

    fn repeats(&self, ordinal: usize) -> Option<&ArmOrder> {
        self.repeats
            .binary_search_by_key(&(ordinal as u32), |&(key, _)| key)
            .ok()
            .map(|i| self.repeats[i].1.as_ref())
    }

    pub(crate) fn switch_cases<'a>(
        &'a self,
        ordinal: usize,
        edges: &'a [u32],
    ) -> impl Iterator<Item = u32> + 'a {
        let order = self.repeats(ordinal);
        let len = order.map_or(edges.len(), |arms| arms.order.len());
        (1..len).map(move |i| edges[order.map_or(i, |arms| arms.order[i] as usize)])
    }

    /// Count each edge, including function entry and parallel edges.
    pub(super) fn incoming(&self, cancel: &CancellationToken) -> Result<Vec<usize>, Cancelled> {
        let mut incoming = vec![0; self.len()];
        incoming[0] = 1;
        for block in 0..self.len() {
            let order = self.repeats(self.operations(block).end - 1);
            for (i, &succ) in self.successors(block).iter().enumerate() {
                cancel.check()?;
                let count = order.map_or(1, |arms| arms.counts[i]);
                let n = &mut incoming[succ as usize];
                // Consumers distinguish unique predecessors from shared ones.
                *n = usize::saturating_add(*n, count);
            }
        }
        Ok(incoming)
    }

    pub(crate) fn jumps_to_entry(&self) -> bool {
        self.targets.contains(&0)
    }

    /// Decoded instruction ordinals, including any explicit terminator.
    pub(crate) fn operations(&self, block: usize) -> Range<usize> {
        let range = &self.blocks[block].ops;
        range.start as usize..range.end as usize
    }

    pub(crate) fn staged_entry(&self, block: usize) -> u32 {
        self.blocks[block].staged.staged_refs.unwrap_or(0)
    }

    pub(crate) fn clean_entry(&self, block: usize) -> bool {
        self.blocks[block].staged.staged_refs.is_none()
    }

    pub(crate) fn successors(&self, block: usize) -> &[u32] {
        let start = self.blocks[block].edges as usize;
        let end = self
            .blocks
            .get(block + 1)
            .map_or(self.targets.len(), |next| next.edges as usize);
        &self.targets[start..end]
    }
}
