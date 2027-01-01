//! Language proofs on one revision of the checked SSA graph. The only
//! inputs are exact declarations, immutable construction and bound uses.
//! Publish no fact until all loop entries have reached a fixed point.
pub mod interval;
mod state;
mod transfer;

#[cfg(test)]
mod tests;

use self::{
    interval::Interval,
    state::{Merge, State},
};
use super::{
    check_cancel,
    graph::{
        self, Budget, OptConfig,
        flow::{self, Dominance},
        values::Values,
    },
};
use crate::diagnostic::BackendCompileError as Error;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    jit::{
        EnumOp, FieldLayout, FieldShape, JitBody, JitInstruction, NativeEffect, ScalarCondition,
        ScalarOperand, ScalarTerminator, Transfer,
    },
    numeric_exec::payload::operation::ScalarOperation,
};
use kagari_types::arithmetic::IntegerBinaryOp;
use std::{
    collections::{BTreeMap, VecDeque},
    mem,
};

/// Graph-derived bounds at one indexed use. An exact length
/// still requires the full unsigned comparison. Only an in-range proof
/// discharges it. Neither case changes element or store validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayBounds {
    Dynamic,
    Exact(u16),
    InRange,
}

/// All issuers at one Compact PC must agree. A word can project more
/// than one operation, especially in a lowered iteration.
#[derive(Clone, Default)]
pub struct Guards {
    accesses: BTreeMap<usize, ArrayBounds>,
    lengths: BTreeMap<u32, ScalarOperand>,
    arithmetic: BTreeMap<usize, OverflowCheck>,
    divisions: BTreeMap<usize, Division>,
    selected: BTreeMap<usize, bool>,
    branches: BTreeMap<usize, BranchChange>,
}

/// Independent facts for division and remainder. Even wrapping arithmetic
/// must reject zero and the signed minimum divided by minus one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Division {
    pub nonzero: bool,
    pub no_overflow: bool,
    pub unsigned: bool,
}

/// Physical test after range analysis and loop layout. Keep the
/// projected CFG and its edge arguments intact for both translators.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BranchChange {
    Constant(bool),
    Invert,
}

/// How to detect overflow in the result at the operation's declared
/// width. A sign test still reports a checked fault at the original PC.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub(super) enum OverflowCheck {
    #[default]
    Full,
    Fits,
    RejectNegative,
    RejectNonnegative,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tag {
    Scalar(u16),
    Header(u16),
    Direct,
}

impl Guards {
    /// Only require spare storage when a partial expansion depends on it.
    /// An unreachable residual needs none, even for a deferred commit.
    /// Keep both CFG edges and their origins for verification. Lowering
    /// folds only the branch and leaves the successful call poll intact.
    fn resolve_admission(
        &mut self,
        body: &JitBody,
        dom: &Dominance,
        reachable: &[bool],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        for fragment in &body.ssa.working.fragments {
            check_cancel(cancel)?;
            let slow = fragment.residual;
            let Some(entry) = dom.parent(slow) else {
                continue;
            };
            let block = &body.blocks[entry];
            let ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(id),
                yes,
                no,
            } = block.terminator
            else {
                continue;
            };
            let preds = &dom.predecessors[slow];
            budget.spend(block.instructions.len() + preds.len(), 32)?;
            // Excluding all calls cannot discharge a capture check.
            let capacity_only = |op: &JitInstruction| {
                matches!(op, JitInstruction::FrameFits { dst, pc, check_captures: false, .. }
                    if *dst == id && *pc == fragment.call)
            };
            if no != slow || yes == slow || !block.instructions.iter().any(capacity_only) {
                continue;
            }
            let excluded = |&pred: &u32| {
                let from = pred as usize;
                // A dead block has no recorded branch decision. Only the
                // converged solver can distinguish it from an unknown edge.
                if from == entry || !reachable[from] {
                    return true;
                }
                let ScalarTerminator::Branch { yes, no, .. } = body.blocks[from].terminator else {
                    return false;
                };
                matches!(self.branches.get(&from), Some(BranchChange::Constant(taken))
                    if (if *taken {yes} else {no}) != slow)
            };
            // Prefix construction moves all observations to the exits.
            // With just the original poll and call left there, the caller
            // can decide first. A miss still admits the physical call.
            // Check the final exits since escape analysis can sink a
            // producer into them after the initial expansion.
            let poll_only = matches!(
                body.blocks[fragment.success].instructions.as_slice(),
                [JitInstruction::Poll { .. }]
            ) && matches!(
                body.blocks[slow].instructions.as_slice(),
                [JitInstruction::Direct(_)]
            );
            if poll_only || preds.iter().all(excluded) {
                self.branches.insert(entry, BranchChange::Constant(true));
            }
        }
        Ok(())
    }

    pub(super) fn prefer_fallthrough(&mut self, block: usize) {
        self.branches.entry(block).or_insert(BranchChange::Invert);
    }

    /// Jump to a loop exit when possible. Swap both complete edge
    /// argument lists with the negation, never just the destinations.
    pub fn branch<T, E>(
        &self,
        from: usize,
        test: T,
        yes: E,
        no: E,
        change: impl FnOnce(T, BranchChange) -> T,
    ) -> (T, E, E) {
        match self.branches.get(&from).copied() {
            Some(BranchChange::Invert) => (change(test, BranchChange::Invert), no, yes),
            Some(op) => (change(test, op), yes, no),
            None => (test, yes, no),
        }
    }

    /// Immutable count for a root SSA definition in this revision. A slot
    /// names the evaluated scalar definition, not its mutable bank home.
    pub fn array_length(&self, root: u32) -> Option<ScalarOperand> {
        self.lengths.get(&root).copied()
    }

    pub fn bounds(&self, pc: usize) -> ArrayBounds {
        self.accesses
            .get(&pc)
            .copied()
            .unwrap_or(ArrayBounds::Dynamic)
    }

    pub fn in_range(&self, pc: usize) -> bool {
        self.bounds(pc) == ArrayBounds::InRange
    }

    pub fn fits(&self, pc: usize) -> bool {
        self.overflow(pc) == OverflowCheck::Fits
    }

    pub(super) fn overflow(&self, pc: usize) -> OverflowCheck {
        self.arithmetic.get(&pc).copied().unwrap_or_default()
    }

    pub(super) fn division(&self, pc: usize) -> Division {
        self.divisions.get(&pc).copied().unwrap_or_default()
    }

    fn record_division(&mut self, pc: usize, domain: Interval, x: Interval, y: Interval) {
        let proof = Division {
            nonzero: y.lo > 0 || y.hi < 0,
            no_overflow: domain.lo == 0 || x.lo > domain.lo || y.lo > -1 || y.hi < -1,
            unsigned: x.lo >= 0 && y.lo > 0,
        };
        self.divisions
            .entry(pc)
            .and_modify(|known| {
                known.nonzero &= proof.nonzero;
                known.no_overflow &= proof.no_overflow;
                known.unsigned &= proof.unsigned;
            })
            .or_insert(proof);
    }

    pub fn selected(&self, pc: usize) -> bool {
        self.selected.get(&pc) == Some(&true)
    }

    fn payload(&mut self, pc: usize, ok: bool) {
        self.selected
            .entry(pc)
            .and_modify(|known| *known &= ok)
            .or_insert(ok);
    }

    fn checked(&mut self, pc: usize, check: OverflowCheck) {
        self.arithmetic
            .entry(pc)
            .and_modify(|prior| {
                if *prior != check {
                    *prior = OverflowCheck::Full;
                }
            })
            .or_insert(check);
    }

    fn access(&mut self, pc: usize, bounds: ArrayBounds) {
        self.accesses
            .entry(pc)
            .and_modify(|entry| {
                if *entry != bounds {
                    *entry = ArrayBounds::Dynamic
                }
            })
            .or_insert(bounds);
    }

    /// Original site of a possible Runtime transfer after installation
    /// and guard analysis. Staging and binding have no transfer of their own.
    pub fn transfer_pc(&self, op: &JitInstruction) -> Option<u32> {
        if self.effect(op) != NativeEffect::Runtime {
            return None;
        }
        graph::origin(op).map(|pc| pc as u32)
    }

    /// Effect at an original operation after applying its checked guards.
    pub fn effect(&self, op: &JitInstruction) -> NativeEffect {
        match op {
            JitInstruction::Enum {
                pc,
                operation:
                    EnumOp::Scalar { .. }
                    | EnumOp::Direct { .. }
                    | EnumOp::Nested { .. }
                    | EnumOp::PairPayload { .. }
                    | EnumOp::GroupRoot { .. },
                ..
            }
            | JitInstruction::Field {
                pc,
                layout:
                    FieldLayout {
                        shape: FieldShape::Variant(_),
                        ..
                    },
                transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                ..
            } if self.selected(*pc) => NativeEffect::Local,
            _ => op.effect(),
        }
    }

    /// Inspect a standalone projected body under the default analysis budget.
    pub fn derive(body: &JitBody, cancel: &CancellationToken) -> Result<Self, Error> {
        let mut budget = Budget::new(OptConfig::default());
        let nodes = flow::operands(body, &mut budget, cancel)?;
        Self::analyze(body, None, &nodes, &mut budget, cancel)
    }

    pub(super) fn analyze(
        body: &JitBody,
        dominance: Option<&Dominance>,
        nodes: &[Vec<Values>],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        if body.blocks.is_empty() || budget.edge_facts == 0 {
            return Ok(Self::default());
        }
        match Solver::solve(body, dominance, nodes, budget, cancel) {
            Err(e) if e.is_unsupported() => Ok(Self::default()),
            other => other,
        }
    }
}

struct Solver<'a> {
    body: &'a JitBody,
    nodes: &'a [Vec<Values>],
    aliases: BTreeMap<u32, u32>,
    producers: BTreeMap<u32, &'a JitInstruction>,
    proofs: Guards,
}

impl<'a> Solver<'a> {
    fn id(&self, v: u32) -> u32 {
        self.aliases.get(&v).copied().unwrap_or(v)
    }

    fn same_type(&self, a: u32, b: u32) -> bool {
        let root = |id| self.body.root_type(id);
        root(a).is_some() && root(a) == root(b)
    }

    fn definitions(
        &mut self,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        for block in &self.body.blocks {
            check_cancel(cancel)?;
            budget.spend(block.instructions.len(), block.instructions.len() * 32)?;
            for op in &block.instructions {
                match *op {
                    JitInstruction::Copy { dst, src } => {
                        self.aliases.insert(dst, src);
                    }
                    JitInstruction::CopyRoot { dst, src } if self.same_type(dst, src) => {
                        self.aliases.insert(dst, src);
                    }
                    JitInstruction::Constant { dst, .. }
                    | JitInstruction::Numeric {
                        dst,
                        op: ScalarOperation::Compare { .. },
                        ..
                    }
                    | JitInstruction::Enum {
                        dst,
                        operation: EnumOp::Tag { .. } | EnumOp::PairTag { .. },
                        ..
                    } => {
                        self.producers.insert(dst, op);
                    }
                    _ => {}
                }
            }
        }
        // Flatten copies once. Phi definitions remain distinct even when
        // a particular incoming edge carries the same value twice.
        for mut id in self.aliases.keys().copied().collect::<Vec<_>>() {
            let mut root = id;
            while let Some(&next) = self.aliases.get(&root) {
                budget.spend(1, 0)?;
                check_cancel(cancel)?;
                root = next;
            }
            while let Some(next) = self.aliases.get_mut(&id) {
                id = mem::replace(next, root);
            }
        }
        Ok(())
    }

    fn bind_length(&mut self, root: u32, length: ScalarOperand) {
        let count = match length {
            ScalarOperand::Slot(src) => {
                let id = self.id(src);
                if let Some(JitInstruction::Constant { bits, .. }) = self.producers.get(&id)
                    && let Ok(n) = i32::try_from(*bits)
                {
                    ScalarOperand::Immediate(n)
                } else {
                    ScalarOperand::Slot(id)
                }
            }
            immediate => immediate,
        };
        self.proofs.lengths.insert(root, count);
    }

    fn propagate_lengths(
        &mut self,
        order: &[usize],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        if self.proofs.lengths.is_empty() {
            return Ok(());
        }
        budget.spend(order.len() + self.aliases.len(), 0)?;
        // All constructors are known before visiting joins. A self-copy
        // preserves the previous count but cannot seed one. An unresolved
        // cycle or any other unknown input keeps the physical header load.
        for &block in order {
            check_cancel(cancel)?;
            let Some(join) = self.body.blocks[block].parameters.get(&self.body.ssa.joins) else {
                continue;
            };
            'column: for (dst, inputs) in join.columns() {
                check_cancel(cancel)?;
                budget.spend(1, 0)?;
                if self.body.root_type(dst).is_none() {
                    continue;
                }
                budget.spend(inputs.len(), 0)?;
                let mut common = None;
                for &src in inputs {
                    check_cancel(cancel)?;
                    let src = self.id(src);
                    if src == dst {
                        continue;
                    }
                    let Some(count) = self.proofs.array_length(src) else {
                        continue 'column;
                    };
                    if common
                        .replace(count)
                        .is_some_and(|previous| previous != count)
                    {
                        continue 'column;
                    }
                }
                if let Some(count) = common {
                    budget.spend(1, 32)?;
                    self.proofs.lengths.insert(dst, count);
                }
            }
        }
        for (&dst, &src) in &self.aliases {
            check_cancel(cancel)?;
            if let Some(count) = self.proofs.array_length(src) {
                budget.spend(1, 32)?;
                self.proofs.lengths.insert(dst, count);
            }
        }
        Ok(())
    }

    fn solve(
        body: &'a JitBody,
        dominance: Option<&Dominance>,
        nodes: &'a [Vec<Values>],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<Guards, Error> {
        let standalone;
        let order = if let Some(dom) = dominance {
            &dom.order
        } else {
            standalone = flow::reverse_postorder(body, cancel)?;
            &standalone
        };
        let mut solver = Self {
            body,
            nodes,
            aliases: BTreeMap::new(),
            producers: BTreeMap::new(),
            proofs: Guards::default(),
        };
        solver.definitions(budget, cancel)?;
        let n = body.blocks.len();
        budget.spend(n, n * 128)?;
        let mut incoming = vec![None; n];
        let mut changes = vec![0usize; n];
        let mut rank = vec![0; n];
        for (r, &id) in order.iter().enumerate() {
            rank[id] = r;
        }
        let mut widening = vec![false; n];
        incoming[0] = Some(State::new(budget.edge_facts));
        let mut queue = VecDeque::from([0usize]);
        let mut queued = vec![false; n];
        while let Some(id) = queue.pop_front() {
            check_cancel(cancel)?;
            queued[id] = false;
            let entry = incoming[id].as_ref().expect("queued state");
            entry.charge(budget)?;
            let mut state = entry.clone();
            solver.block(id, &mut state, false, budget, cancel)?;
            let term = &body.blocks[id].terminator;
            for (arm, to) in term.successors().enumerate() {
                check_cancel(cancel)?;
                if to == 0 {
                    continue;
                }
                let Some(edge) = solver.edge(&state, id, arm, to, budget)? else {
                    continue;
                };
                if let Some(current) = &mut incoming[to] {
                    current.charge(budget)?;
                    let mode = if rank[id] >= rank[to] && changes[to] >= 2 {
                        widening[to] = true;
                        Merge::Widen
                    } else if widening[to] {
                        Merge::ForwardAfterWidening
                    } else {
                        Merge::Join
                    };
                    if !current.join(&edge, mode) {
                        continue;
                    }
                    changes[to] += 1;
                } else {
                    incoming[to] = Some(edge);
                }
                if !queued[to] {
                    queue.push_back(to);
                    queued[to] = true;
                }
            }
        }
        if widening.contains(&true) {
            solver.narrow(order, &rank, &mut incoming, budget, cancel)?;
        }
        // Reuse the drained worklist's storage. Drop each block's facts
        // after its last transfer, retaining only final reachability.
        let mut reachable = queued;
        for (id, state) in incoming.into_iter().enumerate() {
            reachable[id] = state.is_some();
            if let Some(mut state) = state {
                check_cancel(cancel)?;
                solver.block(id, &mut state, true, budget, cancel)?;
            }
        }
        if let Some(dom) = dominance {
            solver
                .proofs
                .resolve_admission(body, dom, &reachable, budget, cancel)?;
        }
        solver.propagate_lengths(order, budget, cancel)?;
        Ok(solver.proofs)
    }

    fn edge(
        &self,
        state: &State,
        id: usize,
        arm: usize,
        to: usize,
        budget: &mut Budget,
    ) -> Result<Option<State>, Error> {
        // A later incoming or widening can reopen the other arm. Every
        // changed entry is queued again. Publish only the final decision.
        if let ScalarTerminator::Branch { condition, .. } = self.body.blocks[id].terminator
            && self
                .known(state, condition)
                .is_some_and(|yes| yes != (arm == 0))
        {
            return Ok(None);
        }
        state.charge(budget)?;
        let mut edge = state.clone();
        self.refine(&self.body.blocks[id].terminator, arm, &mut edge);
        if let Some(join) = self.body.blocks[to].parameters.get(&self.body.ssa.joins) {
            let args = join
                .inputs(id as u32)
                .ok_or_else(|| Error::unsupported("missing join inputs"))?;
            edge.rename(args.map(|(dst, src)| (dst, self.id(src))), budget)?;
        }
        Ok(Some(edge))
    }

    /// One bounded narrowing sweep. Seed every cyclic cut with its
    /// post-fixpoint transfer, then recompute forward edges in topological
    /// order. This restores e.g. a strict upper bound at a loop entry
    /// without assuming the first iteration runs or constraining its exit.
    fn narrow(
        &mut self,
        order: &[usize],
        rank: &[usize],
        incoming: &mut Vec<Option<State>>,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let body = self.body;
        let mut next = vec![None; incoming.len()];
        next[0] = Some(State::new(budget.edge_facts));
        for backward in [true, false] {
            for &id in order {
                check_cancel(cancel)?;
                let edges = || {
                    body.blocks[id]
                        .terminator
                        .successors()
                        .enumerate()
                        .filter(|&(_, to)| to != 0 && (rank[id] >= rank[to]) == backward)
                };
                if edges().next().is_none() {
                    continue;
                }
                let input = if backward { &incoming[id] } else { &next[id] };
                let Some(input) = input else {
                    // Every incoming edge was proven infeasible.
                    continue;
                };
                input.charge(budget)?;
                let mut state = input.clone();
                self.block(id, &mut state, false, budget, cancel)?;
                for (arm, to) in edges() {
                    check_cancel(cancel)?;
                    let Some(edge) = self.edge(&state, id, arm, to, budget)? else {
                        continue;
                    };
                    if let Some(other) = &mut next[to] {
                        other.charge(budget)?;
                        other.join(&edge, Merge::Join);
                    } else {
                        next[to] = Some(edge);
                    }
                }
            }
        }
        *incoming = next;
        Ok(())
    }

    fn block(
        &mut self,
        id: usize,
        state: &mut State,
        record: bool,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let block = &self.body.blocks[id];
        budget.spend(block.instructions.len() + 1, 0)?;
        // Values defined by this visit must not inherit an earlier
        // iteration's constraints, including implicit equalities.
        for node in &self.nodes[id] {
            for &(dst, _) in &node.writes {
                state.forget(dst);
            }
        }
        for op in &block.instructions {
            check_cancel(cancel)?;
            self.transfer(op, state, record);
        }
        if record
            && let ScalarTerminator::Branch { condition, .. } = block.terminator
            && let Some(truth) = self.known(state, condition)
        {
            self.proofs
                .branches
                .insert(id, BranchChange::Constant(truth));
        }
        if let ScalarTerminator::ForLoop {
            pc,
            index,
            next,
            step,
            ..
        } = block.terminator
        {
            let ty = self.loop_type(index);
            let lhs = ScalarOperand::Slot(index);
            let rhs = ScalarOperand::Immediate(step);
            let check = self.binary(state, next, ty, IntegerBinaryOp::Add, [lhs, rhs]);
            if record {
                self.proofs.checked(pc as usize, check);
            }
        }
        Ok(())
    }
}
