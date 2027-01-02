//! Reverse postorder, immediate dominators and edge-specific root liveness.
use super::{Analysis, Budget, Poll, Values, check, check_cancel, invalid, origin};
use crate::{compact::guards::Guards, diagnostic::BackendCompileError};
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::jit::{
    BlockParams, Home, JitBody, JitInstruction as Op, JitTrap, NativeEffect, ScalarTerminator,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ptr,
    sync::Arc,
};

pub(in crate::compact) fn reverse_postorder(
    body: &JitBody,
    cancel: &CancellationToken,
) -> Result<Vec<usize>, BackendCompileError> {
    let n = body.blocks.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut stack = vec![(0usize, false)];
    let mut seen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while let Some((id, done)) = stack.pop() {
        check_cancel(cancel)?;
        if done {
            order.push(id);
        } else if !*seen
            .get(id)
            .ok_or_else(|| invalid("invalid SSA successor"))?
        {
            seen[id] = true;
            stack.push((id, true));
            stack.extend(
                body.blocks[id]
                    .terminator
                    .successors()
                    .map(|to| (to, false)),
            );
        }
    }
    order.reverse();
    Ok(order)
}

pub(in crate::compact) fn operands(
    body: &JitBody,
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<Vec<Vec<Values>>, BackendCompileError> {
    let mut values = Vec::with_capacity(body.blocks.len());
    for block in &body.blocks {
        check_cancel(cancel)?;
        let mut nodes = Vec::with_capacity(block.instructions.len() + 1);
        for op in &block.instructions {
            nodes.push(Values::instruction(op, body, budget)?);
        }
        nodes.push(Values::terminator(&block.terminator));
        values.push(nodes);
    }
    Ok(values)
}

pub struct Dominance {
    pub predecessors: Vec<Vec<u32>>,
    pub order: Vec<usize>,
    parent: Vec<usize>,
    interval: Vec<(usize, usize)>,
    pub(super) loops: Vec<(usize, BTreeSet<usize>)>,
    pub(in crate::compact) repeated: BTreeSet<usize>,
}

impl Dominance {
    pub fn dominates(&self, a: usize, b: usize) -> bool {
        let (start, end) = self.interval[a];
        (start..end).contains(&self.interval[b].0)
    }

    pub fn parent(&self, block: usize) -> Option<usize> {
        (block != 0).then(|| self.parent[block])
    }

    fn derive(
        body: &JitBody,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let n = body.blocks.len();
        if n == 0 {
            return Err(invalid("missing SSA entry"));
        }
        budget.spend(n, n * 128)?;
        let mut predecessors = vec![Vec::new(); n];
        for (from, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            for to in block.terminator.successors() {
                let incoming = predecessors
                    .get_mut(to)
                    .ok_or_else(|| invalid("invalid SSA successor"))?;
                if incoming.last() != Some(&(from as u32)) {
                    incoming.push(from as u32);
                }
            }
        }
        predecessors[0].push(BlockParams::ENTRY);
        let order = reverse_postorder(body, cancel)?;
        if order.len() != n {
            return Err(invalid("unreachable SSA block"));
        }
        let mut rank = vec![0; n];
        for (r, &id) in order.iter().enumerate() {
            rank[id] = r;
        }
        let mut parent = vec![usize::MAX; n];
        parent[0] = 0;
        loop {
            let mut changed = false;
            for &id in &order[1..] {
                check_cancel(cancel)?;
                budget.spend(predecessors[id].len(), 0)?;
                let mut known = predecessors[id]
                    .iter()
                    .map(|&p| p as usize)
                    .filter(|&p| parent[p] != usize::MAX);
                let mut common = known
                    .next()
                    .ok_or_else(|| invalid("unreachable SSA predecessor"))?;
                for mut p in known {
                    while p != common {
                        budget.spend(1, 0)?;
                        if rank[p] > rank[common] {
                            p = parent[p];
                        } else {
                            common = parent[common];
                        }
                    }
                }
                if parent[id] != common {
                    parent[id] = common;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut children = vec![Vec::new(); n];
        for &id in &order[1..] {
            children[parent[id]].push(id);
        }
        let mut interval = vec![(0, 0); n];
        let mut stack = vec![(0, false)];
        let mut time = 0;
        while let Some((id, done)) = stack.pop() {
            if done {
                interval[id].1 = time;
            } else {
                interval[id].0 = time;
                time += 1;
                stack.push((id, true));
                stack.extend(children[id].iter().map(|&child| (child, false)));
            }
        }
        Ok(Self {
            predecessors,
            order,
            parent,
            interval,
            loops: Vec::new(),
            repeated: BTreeSet::new(),
        })
    }

    /// Collect all latches of each natural loop. An irreducible
    /// edge alone establishes neither membership nor preference.
    fn find_loops(
        &mut self,
        body: &JitBody,
        guards: &mut Guards,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        if !body.has_loop() {
            return Ok(());
        }
        let mut todo = Vec::new();
        for &head in &self.order {
            check_cancel(cancel)?;
            budget.spend(
                self.predecessors[head].len(),
                self.predecessors[head].len() * 8,
            )?;
            todo.extend(self.predecessors[head].iter().filter_map(|&p| {
                (p != BlockParams::ENTRY && self.dominates(head, p as usize)).then_some(p as usize)
            }));
            if todo.is_empty() {
                continue;
            }
            budget.spend(1, 192)?;
            let mut members = BTreeSet::from([head]);
            while let Some(id) = todo.pop() {
                check_cancel(cancel)?;
                if members.insert(id) {
                    let preds = &self.predecessors[id];
                    budget.spend(preds.len() + 1, 192 + preds.len() * 8)?;
                    todo.extend(preds.iter().map(|&p| p as usize));
                }
            }
            for &id in &members {
                self.repeated.insert(id);
                if let ScalarTerminator::Branch { yes, no, .. } = body.blocks[id].terminator
                    && members.contains(&yes)
                    && !members.contains(&no)
                {
                    guards.prefer_fallthrough(id);
                }
            }
            self.loops.push((head, members));
        }
        Ok(())
    }
}

impl Analysis {
    pub(super) fn derive(
        body: &JitBody,
        input: &[Option<JitBody>],
        index: usize,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        #[cfg(feature = "jit-call-controls")]
        let _analysis = timing::nested("analysis");
        let dominance = Dominance::derive(body, budget, cancel)?;
        let values = operands(body, budget, cancel)?;
        if cfg!(debug_assertions)
            || !ptr::eq(body, input[index].as_ref().expect("present original"))
        {
            #[cfg(feature = "jit-call-controls")]
            let _verification = timing::nested("verification");
            check::verify(body, input, index, &dominance, &values, budget, cancel)?;
        }
        let mut has_polls = false;
        for site in Poll::sites(body) {
            check_cancel(cancel)?;
            let valid = if budget.target.packed_polls() {
                site.in_frame(&body.ssa.working, input).is_some()
            } else {
                body.ssa.working.scopes.is_empty() && site.word().is_some()
            };
            if !valid {
                return Err(BackendCompileError::unsupported(
                    "native poll origin is out of range",
                ));
            }
            has_polls = true;
        }
        let mut facts = Self {
            dominance,
            has_polls,
            guards: Arc::default(),
            live_roots: BTreeMap::new(),
        };
        if !body.refs.is_empty() || !body.ssa.working.roots.is_empty() {
            facts.liveness(body, &values, budget, cancel)?;
        }
        let mut guards = Guards::analyze(body, Some(&facts.dominance), &values, budget, cancel)?;
        if let Err(e) = facts
            .dominance
            .find_loops(body, &mut guards, budget, cancel)
            && !e.is_unsupported()
        {
            return Err(e);
        }
        facts.guards = Arc::new(guards);
        Ok(facts)
    }

    /// A working-only root has no shadow slot. Poll failure only
    /// unwinds, but any collecting transfer needs a physical owner for
    /// every live reference. Check again after changing guard proofs.
    pub(super) fn recoverable(&self, body: &JitBody, index: usize) -> bool {
        let working = &body.ssa.working;
        if working.roots.is_empty() && working.scopes.is_empty() {
            return true;
        }
        for (&(b, i), roots) in &self.live_roots {
            let block = &body.blocks[b];
            if let Some(op) = block.instructions.get(i) {
                let collecting = if working.scopes.is_empty() {
                    // A public entry may have no installed guards.
                    op.effect() == NativeEffect::Runtime || matches!(op, Op::Primitive { .. })
                } else {
                    self.guards.effect(op) == NativeEffect::Runtime
                };
                if !collecting {
                    continue;
                }
            } else if !working.scopes.is_empty()
                || !matches!(block.terminator, ScalarTerminator::NativeFailure { .. })
            {
                // The installed target of a sealed Never provider is
                // a terminal fault. Only a rebindable entry can replay.
                continue;
            }
            if roots
                .iter()
                .any(|&id| matches!(body.ssa.homes[id as usize], Home::Local(_)))
            {
                return false;
            }
        }
        // Scalar-only bodies have no root map, but a later change
        // must not turn a local nested instruction back into a miss.
        working.scopes.is_empty()
            || !body
                .blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|op| self.needs_frame(body, index, op))
    }

    pub(super) fn needs_frame(&self, body: &JitBody, index: usize, op: &Op) -> bool {
        self.guards.effect(op) == NativeEffect::Runtime
            && origin(op).is_some_and(|key| key >= JitTrap::PC_LIMIT)
            && !matches!(op, Op::Direct(s) if s.target == index && !body.banked()
                && body.ssa.working.scope(s.pc).is_some_and(|scope| scope.target == index))
    }

    fn liveness(
        &mut self,
        body: &JitBody,
        values: &[Vec<Values>],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let mut entry = vec![BTreeSet::new(); body.blocks.len()];
        let mut pending: VecDeque<_> = self.dominance.order.iter().rev().copied().collect();
        let mut queued = vec![true; entry.len()];
        let root = |id: &u32| {
            matches!(
                body.ssa.homes[*id as usize],
                Home::Root(_) | Home::RootWindow(_) | Home::Local(_)
            )
        };
        while let Some(id) = pending.pop_front() {
            check_cancel(cancel)?;
            queued[id] = false;
            let block = &body.blocks[id];
            let mut live = BTreeSet::new();
            for to in block.terminator.successors() {
                budget.spend(1 + entry[to].len(), 0)?;
                live.extend(entry[to].iter().copied());
                if let Some(join) = body.blocks[to].parameters.get(&body.ssa.joins) {
                    let edge = join
                        .inputs(id as u32)
                        .ok_or_else(|| invalid("missing predecessor arguments"))?;
                    for (_, arg) in edge {
                        if root(&arg) {
                            live.insert(arg);
                        }
                    }
                }
            }
            for (i, node) in values[id].iter().enumerate().rev() {
                budget.spend(1 + node.reads.len(), 0)?;
                for &(dst, _) in &node.writes {
                    live.remove(&dst);
                }
                live.extend(
                    node.reads
                        .iter()
                        .filter_map(|&(src, _)| root(&src).then_some(src)),
                );
                if (i == block.instructions.len() && Poll::edge(&block.terminator).is_some())
                    || block.instructions.get(i).and_then(origin).is_some()
                {
                    budget.spend(live.len(), live.len() * 4)?;
                    self.live_roots
                        .insert((id, i), live.iter().copied().collect());
                }
            }
            if let Some(join) = block.parameters.get(&body.ssa.joins) {
                for param in join.parameters() {
                    live.remove(&param);
                }
            }
            if live != entry[id] {
                budget.spend(live.len(), live.len() * 32)?;
                entry[id] = live;
                for &from in &self.dominance.predecessors[id] {
                    if from != BlockParams::ENTRY && !queued[from as usize] {
                        queued[from as usize] = true;
                        pending.push_back(from as usize);
                    }
                }
            }
        }
        Ok(())
    }
}
