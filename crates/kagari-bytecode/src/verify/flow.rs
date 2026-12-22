use super::{
    Budget, Rule, VerifyError, allocate,
    operands::{Operands, Slot},
    origins::Watches,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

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
    // Switch targets are already distinct and back edges go strictly backwards.
    // Only a forward branch can deliver the same state twice to one destination.
    pub(super) fn destinations(&self, next: usize) -> impl Iterator<Item = usize> + '_ {
        match self {
            Self::Branch(target) if *target == next => Self::Next.successors(next),
            _ => self.successors(next),
        }
    }

    // Sealing keeps both arms in execution order, even when they coincide.
    fn successors(&self, next: usize) -> impl Iterator<Item = usize> + '_ {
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
}

// A branch shares untouched initialization groups and exact outgoing types.
// Unwritten window capacity needs no storage, even at a merge. The bank
// bounds limit both directories. Copies and joins spend the work budget.
const GROUP: usize = 16;

struct State {
    initialized: Vec<Rc<[u64; GROUP]>>,
    window: HashMap<u32, Rc<[u32; GROUP]>>,
    // Some(0) still carries scalar writes. A lost type proof does not clean a root.
    staged_refs: Option<u32>,
}

impl State {
    fn new(locals: usize) -> Result<Self, VerifyError> {
        let groups = locals.div_ceil(64 * GROUP);
        let mut initialized = allocate(groups, "flow initialization")?;
        if groups != 0 {
            initialized.resize(groups, Rc::new([0; GROUP]));
        }
        Ok(Self {
            initialized,
            window: HashMap::new(),
            staged_refs: None,
        })
    }

    fn fork(&self, budget: &mut Budget<'_>) -> Result<Self, VerifyError> {
        budget.work(self.initialized.len() + self.window.len())?;
        let mut initialized = allocate(self.initialized.len(), "flow initialization")?;
        initialized.extend_from_slice(&self.initialized);
        let mut window = HashMap::new();
        window
            .try_reserve(self.window.len())
            .map_err(|_| VerifyError::Limit("flow window"))?;
        window.extend(
            self.window
                .iter()
                .map(|(&key, value)| (key, Rc::clone(value))),
        );
        Ok(Self {
            initialized,
            window,
            staged_refs: self.staged_refs,
        })
    }

    fn join(&mut self, incoming: &State, budget: &mut Budget<'_>) -> Result<bool, VerifyError> {
        budget.work(1 + self.initialized.len() + self.window.len())?;
        let mut changed = incoming.staged_refs > self.staged_refs;
        self.staged_refs = self.staged_refs.max(incoming.staged_refs);
        for (page, other) in self.initialized.iter_mut().zip(&incoming.initialized) {
            if Rc::ptr_eq(page, other) {
                continue;
            }
            budget.work(GROUP)?;
            for (i, &value) in other.iter().enumerate() {
                let joined = page[i] & value;
                if joined != page[i] {
                    Rc::make_mut(page)[i] = joined;
                    changed = true;
                }
            }
        }
        let mut work = 0;
        self.window.retain(|slot, page| {
            let Some(other) = incoming.window.get(slot) else {
                changed = true;
                return false;
            };
            if Rc::ptr_eq(page, other) {
                return true;
            }
            work += GROUP;
            for (i, &value) in other.iter().enumerate() {
                if page[i] != 0 && page[i] != value {
                    Rc::make_mut(page)[i] = 0;
                    changed = true;
                }
            }
            page.iter().any(|&ty| ty != 0)
        });
        budget.work(work)?;
        // Bound scans of buckets left empty by a partial intersection.
        // Never charge hash layout details to executable admission.
        if self.window.capacity() > self.window.len() * 4 {
            self.window.shrink_to_fit();
        }
        Ok(changed)
    }

    fn stage(&mut self, slot: u32, ty: u32) -> Result<(), VerifyError> {
        let group = slot / GROUP as u32;
        if !self.window.contains_key(&group) {
            self.window
                .try_reserve(1)
                .map_err(|_| VerifyError::Limit("flow window"))?;
        }
        let page = self
            .window
            .entry(group)
            .or_insert_with(|| Rc::new([0; GROUP]));
        Rc::make_mut(page)[slot as usize % GROUP] = ty;
        Ok(())
    }

    fn staged(&self, slot: u32) -> u32 {
        self.window
            .get(&(slot / GROUP as u32))
            .map_or(0, |page| page[slot as usize % GROUP])
    }

    fn initialized(&self, word: usize) -> u64 {
        self.initialized[word / GROUP][word % GROUP]
    }

    fn initialize(&mut self, local: u32) {
        let word = local as usize / 64;
        let bit = 1 << (local % 64);
        let page = &mut self.initialized[word / GROUP];
        if page[word % GROUP] & bit == 0 {
            Rc::make_mut(page)[word % GROUP] |= bit;
        }
    }

    fn apply(&mut self, effect: &Effect, budget: &mut Budget<'_>) -> Result<(), VerifyError> {
        budget.check()?;
        for local in effect.local_reads(budget)? {
            Rule::Flow.require(
                self.initialized(local as usize / 64) & (1 << (local % 64)) != 0,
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
                self.stage(*slot, *ty)?;
                // Reference slots precede scalar slots in the verifier window.
                let end = if *reference { *slot + 1 } else { 0 };
                self.staged_refs = self.staged_refs.max(Some(end));
            }
            Window::Consume { inputs, mismatch } => {
                budget.work(inputs.slots.iter().len())?;
                for (slot, ty) in inputs.slots.iter() {
                    Rule::Flow.require(self.staged(slot) == ty, mismatch)?;
                }
                // Large staging phases must not tax every later unary call.
                if self.window.capacity() > 4 {
                    self.window = HashMap::new();
                } else {
                    self.window.clear();
                }
                self.staged_refs = None;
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
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Leader {
    #[default]
    Interior,
    Split,
    Single,
    Merge,
}

pub(super) fn verify(
    steps: &[Step],
    mut watches: Option<(&Watches, &mut Budget<'_>)>,
    local_count: usize,
    parameters: impl Iterator<Item = u32>,
    budget: &mut Budget<'_>,
) -> Result<(Cfg, bool), VerifyError> {
    let mut leader = allocate(steps.len(), "flow leaders")?;
    leader.resize(steps.len(), Leader::Interior);
    // Function entry also contributes a predecessor to a loop header.
    leader[0] = Leader::Single;
    for (index, step) in steps.iter().enumerate() {
        budget.check()?;
        if !matches!(step.control, Control::Next) {
            let next = index + 1;
            if next < steps.len() && leader[next] == Leader::Interior {
                leader[next] = Leader::Split;
            }
            for successor in step.control.destinations(next) {
                leader[successor] = match leader[successor] {
                    Leader::Interior | Leader::Split => Leader::Single,
                    Leader::Single | Leader::Merge => Leader::Merge,
                };
            }
        }
    }
    let mut state = State::new(local_count)?;
    for parameter in parameters {
        state.initialize(parameter);
    }
    let mut cfg = Flow::new(&leader, steps, state)?;
    drop(leader);
    let mut watch_valid = true;
    while let Some(block) = cfg.pending.pop_front() {
        budget.check()?;
        let entry = &mut cfg.entries[block];
        entry.queued = false;
        if entry.staged.is_some() {
            budget.work(entry.range.len())?;
            if let Control::Switch(site) = &steps[entry.range.end - 1].control {
                budget.work(site.targets.len())?;
            }
        }
        // A sole predecessor forwards fresh state on every visit. A merge
        // (including a loop header) keeps its monotone intersection.
        let mut state = if entry.merge {
            entry.state.as_ref().unwrap().fork(budget)?
        } else {
            entry.state.take().unwrap()
        };
        entry.staged = Some(EntryWindow {
            staged_refs: state.staged_refs,
        });
        let range = entry.range.clone();
        let mut changes = None;
        if watch_valid && let Some((watches, watch_budget)) = &mut watches {
            let first = steps[range.start].pc;
            let check = watches.active(first, watch_budget).and_then(|mut active| {
                if active.any(|(word, bits)| bits & !state.initialized(word) != 0) {
                    return Ok(None);
                }
                watches.after(first, watch_budget).map(Some)
            });
            match check {
                Ok(Some(cursor)) => changes = Some((cursor, &mut **watch_budget)),
                Ok(None) | Err(VerifyError::Limit(_)) => watch_valid = false,
                Err(error) => return Err(error),
            }
        }
        for step in &steps[range.clone()] {
            if watch_valid && let Some((cursor, watch_budget)) = &mut changes {
                for (word, _, bits) in cursor.through(step.pc) {
                    match watch_budget.work(1) {
                        Ok(()) if bits & !state.initialized(word) == 0 => (),
                        Ok(()) | Err(VerifyError::Limit(_)) => {
                            watch_valid = false;
                            break;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            state
                .apply(&step.effect, budget)
                .map_err(|error| error.at_pc(step.pc as usize))?;
        }
        let mut successors = steps[range.end - 1]
            .control
            .destinations(range.end)
            .peekable();
        while let Some(successor) = successors.next() {
            if successors.peek().is_none() {
                cfg.propagate(cfg.indices[successor], state, budget)?;
                break;
            }
            cfg.propagate(cfg.indices[successor], state.fork(budget)?, budget)?;
        }
    }
    Ok((cfg.into_cfg(budget)?, watch_valid))
}

#[derive(Default)]
struct Entry {
    range: Range<usize>,
    state: Option<State>,
    merge: bool,
    staged: Option<EntryWindow>,
    queued: bool,
}

struct Flow {
    indices: Vec<usize>,
    entries: Vec<Entry>,
    pending: VecDeque<usize>,
}

impl Flow {
    fn new(leaders: &[Leader], steps: &[Step], initial: State) -> Result<Self, VerifyError> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut indices = allocate(leaders.len(), "flow block indices")?;
        indices.resize(leaders.len(), usize::MAX);
        for (start, _) in leaders
            .iter()
            .enumerate()
            .filter(|&(_, leader)| *leader != Leader::Interior)
        {
            indices[start] = entries.len();
            if let Some(previous) = entries.last_mut() {
                previous.range.end = start;
            }
            entries
                .try_reserve(1)
                .map_err(|_| VerifyError::Limit("flow blocks"))?;
            entries.push(Entry {
                range: start..leaders.len(),
                merge: leaders[start] == Leader::Merge
                    || (leaders[start] == Leader::Single
                        && start > 0
                        && matches!(steps[start - 1].control, Control::Next)),
                ..Entry::default()
            });
        }
        entries[0].state = Some(initial);
        entries[0].queued = true;
        let mut pending = VecDeque::new();
        pending
            .try_reserve_exact(entries.len())
            .map_err(|_| VerifyError::Limit("flow queue"))?;
        pending.push_back(0);
        Ok(Self {
            indices,
            entries,
            pending,
        })
    }

    fn into_cfg(self, budget: &Budget<'_>) -> Result<Cfg, VerifyError> {
        let mut blocks = allocate(self.entries.len(), "flow block states")?;
        for entry in self.entries {
            budget.check()?;
            // Even a stage without a definite type can carry a root.
            blocks.push((entry.range, entry.staged));
        }
        Ok(Cfg {
            indices: self.indices,
            blocks,
        })
    }

    fn propagate(
        &mut self,
        target: usize,
        incoming: State,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let entry = &mut self.entries[target];
        let changed = if let Some(stored) = &mut entry.state {
            stored.join(&incoming, budget)?
        } else {
            budget.check()?;
            entry.state = Some(incoming);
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

    // Predecessor analyses need one transfer per source, unlike incoming counts.
    pub(super) fn destinations(&self, block: usize) -> &[u32] {
        let edges = self.successors(block);
        match edges {
            [a, b] if a == b => &edges[..1],
            _ => edges,
        }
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
