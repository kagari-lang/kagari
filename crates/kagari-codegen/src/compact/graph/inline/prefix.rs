//! Partial expansion across a total decision. Either enter the original
//! call with the evaluated arguments or poll and commit the inline path.
//! No failure, store or other observation can precede that choice.
use super::{Budget, Cost, Error, Expander, Op, check_cancel, escape, footprint, splice};
use crate::compact::graph::{exhausted, values::Values};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    jit::{
        BlockParams, DirectCall, JitBody, JitCapacity, JitSlot, JumpKind, NativeEffect,
        ScalarTerminator as Term,
    },
    numeric_exec::payload::operation::ScalarOperation as Numeric,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

/// These expressions have no observable evaluation, even under checked
/// integer policy. Reading a field is safe only for a verified layout
/// with no live-variant check or other miss.
pub(in crate::compact::graph) fn total(op: &Op) -> bool {
    match op {
        Op::Probe { .. }
        | Op::Copy { .. }
        | Op::CopyRoot { .. }
        | Op::Constant { .. }
        | Op::ClearRoot { .. }
        | Op::Hash { .. } => true,
        Op::Field { .. } => op.effect() == NativeEffect::Local,
        Op::Numeric { op, .. } => matches!(
            op,
            Numeric::BitAnd(_)
                | Numeric::BitOr(_)
                | Numeric::BitXor(_)
                | Numeric::BitNot(_)
                | Numeric::FloatAdd(_)
                | Numeric::FloatSub(_)
                | Numeric::FloatMul(_)
                | Numeric::FloatDiv(_)
                | Numeric::FloatRem(_)
                | Numeric::Compare { .. }
                | Numeric::IntegerConvert { .. }
                | Numeric::IntegerToFloat { .. }
                | Numeric::FloatConvert { .. }
                | Numeric::BoolToInteger { .. }
                | Numeric::FloatNeg(_)
                | Numeric::BoolNot
        ),
        _ => false,
    }
}

pub(in crate::compact::graph) fn control(term: &Term) -> bool {
    matches!(
        term,
        Term::Jump {
            kind: JumpKind::Forward | JumpKind::Fallthrough,
            ..
        } | Term::Branch { .. }
            | Term::Switch { .. }
            | Term::Return { .. }
    )
}

/// Charge mandatory nested expansions before cloning a caller. The
/// same worklist proves totality bottom up. Unresolved calls and cycles
/// cannot be speculated and contribute only known costs.
pub(super) fn summarize(
    input: &[Option<JitBody>],
    costs: &mut [Cost],
    mut budget: Budget,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    // Complete all debits before updating the costs. On exhaustion,
    // ordinary expansion still has the original per-body estimates.
    budget.spend(input.len(), input.len() * 64)?;
    let mut uses = vec![vec![]; input.len()];
    let mut remaining = vec![0; input.len()];
    let mut ready = vec![];
    let mut eligible = vec![false; input.len()];
    for (id, source) in input.iter().enumerate() {
        let Some(body) = source else { continue };
        eligible[id] = true;
        for (index, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            budget.spend(block.instructions.len() + 1, 0)?;
            eligible[id] &= control(&block.terminator);
            // A reference input may be needed only on the residual path.
            // Discover candidates by control flow. Splicing checks the
            // argument window and the retained region owns its live roots.
            let conditional = index != 0;
            let mut self_calls = 0;
            costs[id].guarded_transfer |=
                conditional && matches!(block.terminator, Term::NativeFailure { .. });
            for op in &block.instructions {
                costs[id].guarded_transfer |=
                    conditional && matches!(op, Op::Call(_) | Op::Direct(_) | Op::Dispatch(_));
                if let Op::Direct(call) = op
                    && input.get(call.target).is_some_and(Option::is_some)
                    && let Some(users) = uses.get_mut(call.target)
                {
                    budget.spend(1, 32)?;
                    users.push(id);
                    remaining[id] += 1;
                    self_calls += usize::from(call.target == id);
                } else {
                    eligible[id] &= total(op);
                }
            }
            costs[id].single_recursion |= self_calls == 1;
        }
        if remaining[id] == 0 {
            ready.push(id);
        }
    }
    while let Some(id) = ready.pop() {
        check_cancel(cancel)?;
        costs[id].total = eligible[id];
        for &user in &uses[id] {
            costs[user].minimum = costs[user].minimum.saturating_add(costs[id].minimum);
            eligible[user] &= costs[id].total;
            remaining[user] -= 1;
            if remaining[user] == 0 {
                ready.push(user);
            }
        }
    }
    // Each unresolved edge now leads to a cycle of known direct calls.
    for (cost, edges) in costs.iter_mut().zip(remaining) {
        cost.reaches_cycle = edges != 0;
    }
    Ok(())
}

/// Keep only blocks reachable before a barrier and able to reach a
/// normal return. Every other edge targets the single residual call.
fn reduce(child: &mut JitBody, costs: &[Cost], budget: &mut Budget) -> Result<Vec<usize>, Error> {
    let n = child.blocks.len();
    budget.spend(n, n * 96)?;
    let mut parents = vec![vec![]; n];
    let mut seen = vec![false; n];
    let mut todo = vec![0];
    let mut work = vec![];
    let mut barrier = false;
    while let Some(b) = todo.pop() {
        if seen[b] {
            continue;
        }
        seen[b] = true;
        let block = &child.blocks[b];
        if block.staged_entry != 0
            || !control(&block.terminator)
            || block.instructions.iter().any(|op| {
                (op.consumes_window() || op.effect() == NativeEffect::Runtime)
                    && !matches!(op, Op::Direct(call) if costs.get(call.target).is_some_and(|c| c.total))
            })
        {
            barrier = true;
            continue;
        }
        if matches!(block.terminator, Term::Return { .. }) {
            work.push(b);
        }
        for to in block.terminator.successors() {
            budget.spend(1, 16)?;
            parents[to].push(b);
            todo.push(to);
        }
    }
    let mut keep = vec![false; n];
    while let Some(b) = work.pop() {
        if !keep[b] {
            keep[b] = true;
            work.extend(&parents[b]);
        }
    }
    if !keep[0] || !barrier {
        return Ok(vec![]);
    }
    let retained: Vec<_> = (0..n).filter(|&b| keep[b]).collect();
    // Two open edges in a partial fragment: the normal return merge
    // follows its last block, then the ordinary call.
    let mut ids = vec![retained.len() + 1; n];
    for (id, &b) in retained.iter().enumerate() {
        ids[b] = id;
    }
    let mut blocks = Vec::with_capacity(retained.len());
    let mut joins = vec![];
    for &b in &retained {
        let mut block = child.blocks[b].clone();
        let params = block.parameters.get(&child.ssa.joins);
        block.parameters = BlockParams::default();
        if let Some(join) = params {
            let mut cols = vec![];
            let mut preds = vec![];
            for (i, &pred) in join.predecessors().iter().enumerate() {
                if pred == BlockParams::ENTRY {
                    preds.push(pred);
                } else if keep[pred as usize] {
                    preds.push(ids[pred as usize] as u32);
                } else {
                    continue;
                }
                cols.push(i);
            }
            for (dst, args) in join.columns() {
                block
                    .parameters
                    .push(&mut joins, &preds, dst, cols.iter().map(|&i| args[i]));
            }
        }
        let remap = |id: &mut usize| *id = ids[*id];
        match &mut block.terminator {
            Term::Jump { target, .. } => remap(target),
            Term::Branch { yes, no, .. } => {
                remap(yes);
                remap(no);
            }
            Term::Switch { cases, default, .. } => {
                remap(default);
                for (_, to) in cases {
                    remap(to);
                }
            }
            Term::Return { .. } => {}
            _ => unreachable!(),
        }
        blocks.push(block);
    }
    child.blocks = blocks;
    child.ssa.joins = joins.into_boxed_slice();
    Ok(retained)
}

/// The residual call owns its poll and all effects on that path. Defer
/// observable operations and their dependents to the normal return merge
/// after its poll. Every path to the merge must have the same pending
/// instructions in the same order. No branch or join may need their results.
fn finish(body: &mut JitBody, start: usize, budget: &mut Budget) -> Result<bool, Error> {
    let fragment = body.ssa.working.fragments.last().ok_or_else(exhausted)?;
    // Each block is visited once. Paths name prefixes of one sequence,
    // so a merge needs only compare lengths, even for many returns.
    let mut commit = vec![Op::Poll { pc: fragment.call }];
    let mut todo = vec![(start, commit.len(), false)];
    let mut incoming = BTreeMap::new();
    let mut deferred = BTreeSet::new();
    let depends = |node: &Values, pending: &BTreeSet<u32>| {
        node.reads.iter().any(|(src, _)| pending.contains(src))
    };
    while let Some((b, mut count, mut effect)) = todo.pop() {
        if b == fragment.residual {
            continue;
        }
        budget.spend(1, 64)?;
        if let Some(prior) = incoming.get(&b) {
            if *prior != count {
                return Ok(false);
            }
            continue;
        }
        incoming.insert(b, count);
        if b == fragment.success {
            continue;
        }
        if !control(&body.blocks[b].terminator) {
            return Ok(false);
        }
        for op in mem::take(&mut body.blocks[b].instructions) {
            budget.spend(1, 96 + mem::size_of::<Op>())?;
            let node = Values::instruction(&op, body, budget)?;
            if let Op::Probe { ref call, .. } = op {
                // Only the pure calculation may precede its Script poll.
                // The successful path must displace it exactly once.
                if effect || depends(&node, &deferred) || count != commit.len() {
                    return Ok(false);
                }
                commit.push(Op::Poll { pc: call.pc });
                count += 1;
            }
            // A delayed store may alias any subsequent load. Only
            // independent scalar calculations may cross such effects.
            // A poll alone cannot change heap contents or local roots.
            if !total(&op)
                || effect
                    && !matches!(
                        op,
                        Op::Copy { .. } | Op::Constant { .. } | Op::Numeric { .. }
                    )
                || depends(&node, &deferred)
            {
                if count != commit.len() {
                    return Ok(false);
                }
                effect |= !matches!(op, Op::Poll { .. });
                deferred.extend(node.writes.into_iter().map(|(dst, _)| dst));
                commit.push(op);
                count += 1;
            } else {
                body.blocks[b].instructions.push(op);
            }
        }
        let block = &body.blocks[b];
        if depends(&Values::terminator(&block.terminator), &deferred) {
            return Ok(false);
        }
        for to in block.terminator.successors() {
            if let Some(join) = body.blocks[to].parameters.get(&body.ssa.joins) {
                let mut inputs = join.inputs(b as u32).ok_or_else(exhausted)?;
                budget.spend(inputs.len(), 0)?;
                if inputs.any(|(_, src)| deferred.contains(&src)) {
                    return Ok(false);
                }
            }
            budget.spend(1, 32)?;
            todo.push((to, count, effect));
        }
    }
    if incoming.get(&fragment.success) != Some(&commit.len()) {
        return Ok(false);
    }
    body.blocks[fragment.success]
        .instructions
        .splice(0..0, commit);
    Ok(true)
}

impl Expander<'_> {
    fn fragment(
        &mut self,
        body: &mut JitBody,
        site: &DirectCall,
        growth: &mut usize,
    ) -> Result<bool, Error> {
        let Some(child) = self.input.get(site.target).and_then(Option::as_ref) else {
            return Ok(false);
        };
        if site.captures.is_some()
            || child.overflow != body.overflow
            || self.original_guards[site.target].is_none()
        {
            return Ok(false);
        }
        let Some((need, _)) = JitCapacity::frame(body, site, child) else {
            return Ok(false);
        };
        let consumer = self.costs[site.target];
        self.budget.spend(consumer.steps, consumer.bytes)?;
        let mut region = child.clone();
        let blocks = reduce(&mut region, self.costs, self.budget)?;
        if blocks.is_empty() {
            return Ok(false);
        }
        let cost = Cost::measure(&region).growth + 4;
        if cost > *growth {
            return Ok(false);
        }
        *growth -= cost;
        // The residual path repeats this decision. Even when sites
        // share machine code, one complete decision must fit the
        // ordinary expansion budget, including its nested calculations.
        let mut decision = self.budget.growth - cost;
        let Some((block, pos)) = body.blocks.iter().enumerate().find_map(|(b, block)| {
            block
                .instructions
                .iter()
                .position(|op| matches!(op,Op::Direct(c) if c.pc==site.pc))
                .map(|i| (b, i))
        }) else {
            return Ok(false);
        };
        let Some(range) = splice::apply(body, &region, site, block, pos, Some((blocks, need)))
        else {
            return Ok(false);
        };
        for (b, block) in region.blocks.iter().enumerate().rev() {
            for (i, op) in block.instructions.iter().enumerate().rev() {
                if !matches!(op, Op::Direct(_)) {
                    continue;
                }
                let at = (b + range.start, i);
                let Op::Direct(child) = &body.blocks[at.0].instructions[i] else {
                    return Ok(false);
                };
                // Preserve an existing pure leaf when copying it would
                // exhaust growth. Captures and staged roots need the original
                // window. A probe cannot return a borrowed reference.
                // Every nested direct call adds positive minimum growth.
                let cost = self.costs[child.target];
                let Some(left) = decision.checked_sub(cost.minimum) else {
                    return Ok(false);
                };
                decision = left;
                // Share the base case across sibling calls. A linear
                // chain can pay twice at every level for just one exit.
                if site.target == self.index
                    && !consumer.single_recursion
                    && cost.minimum > *growth
                    && cost.total
                    && cost.minimum == cost.growth
                    && child.captures.is_none()
                    && child.args.deferred
                    && child.args.roots != 0
                    && matches!(child.result, JitSlot::Scalar(_))
                    && self.original_guards[child.target].is_some()
                {
                    body.blocks[at.0].instructions[i] = Op::Probe {
                        call: child.clone(),
                        view: None,
                    };
                    continue;
                }
                if !self.expand(body, at, (**child).clone(), 2, growth)? {
                    return Ok(false);
                }
            }
        }
        finish(body, range.start, self.budget)
    }

    /// A residual call can either hide a fresh identity from scalar
    /// replacement or force a physical frame even on non-recursive paths.
    pub(super) fn guarded(
        &mut self,
        body: &mut JitBody,
        growth: &mut usize,
        skipped: &BTreeSet<usize>,
    ) -> Result<(), Error> {
        if self.depth == 0 {
            return Ok(());
        }
        let mut fresh = BTreeSet::new();
        let mut copies = BTreeMap::<u32, Vec<u32>>::new();
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            self.budget.spend(1, 64)?;
            if let Some(site) = escape::constructor(op) {
                fresh.insert(site.dst);
            }
            if let Op::CopyRoot { src, dst } = *op {
                copies.entry(src).or_default().push(dst);
            }
        }
        let mut queue: Vec<_> = fresh.iter().copied().collect();
        while let Some(id) = queue.pop() {
            if let Some(dsts) = copies.remove(&id) {
                for dst in dsts {
                    if fresh.insert(dst) {
                        queue.push(dst);
                    }
                }
            }
        }
        let mut sites = vec![];
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            if let Op::Direct(site) = op
                && !skipped.contains(&site.pc)
                && body.ssa.working.scope(site.pc).is_none()
                && (self
                    .costs
                    .get(site.target)
                    .is_some_and(Cost::benefits_from_prefix)
                    || site
                        .args
                        .deferred_roots(&body.ssa.operands)
                        .iter()
                        .any(|r| fresh.contains(r)))
            {
                sites.push(site.clone());
            }
        }
        for site in sites {
            check_cancel(self.cancel)?;
            let (steps, bytes) = footprint(body);
            self.budget.spend(steps, bytes)?;
            let mut candidate = body.clone();
            let mut remaining = *growth;
            if self.fragment(&mut candidate, &site, &mut remaining)?
                && let Some(left) = growth.checked_sub(super::added_operations(body, &candidate))
            {
                *body = candidate;
                *growth = remaining.min(left);
            }
        }
        Ok(())
    }
}
