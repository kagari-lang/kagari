//! Partial expansion of a total, read-only region. The original call
//! owns every exit that could observe an effect or require a frame.
//! Only a normal return can bypass the call, after checking its storage.
use super::{Budget, Cost, Error, Expander, Op, check_cancel, escape, footprint, splice};
use crate::compact::graph::exhausted;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    jit::{
        BlockParams, DirectCall, JitBody, JitCapacity, JumpKind, NativeEffect,
        ScalarTerminator as Term,
    },
    numeric_exec::payload::operation::ScalarOperation as Numeric,
};
use std::collections::{BTreeMap, BTreeSet};

/// These expressions have no observable evaluation, even under checked
/// integer policy. Reading a field is safe only for a verified layout
/// with no live-variant check or other miss.
pub(in crate::compact::graph) fn total(op: &Op) -> bool {
    match op {
        Op::Copy { .. }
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

fn control(term: &Term) -> bool {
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

/// A direct call is safe to speculate only after its whole call graph
/// has proved total. Cycles and missing callees never enter the work list.
pub(super) fn pure_bodies(
    input: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<Vec<bool>, Error> {
    let mut uses = vec![vec![]; input.len()];
    let mut remaining = vec![0; input.len()];
    let mut ready = vec![];
    let mut eligible = vec![false; input.len()];
    'body: for (id, source) in input.iter().enumerate() {
        let Some(body) = source else { continue };
        for block in &body.blocks {
            check_cancel(cancel)?;
            if !control(&block.terminator) {
                continue 'body;
            }
            for op in &block.instructions {
                if let Op::Direct(call) = op {
                    let Some(users) = uses.get_mut(call.target) else {
                        continue 'body;
                    };
                    users.push(id);
                    remaining[id] += 1;
                } else if !total(op) {
                    continue 'body;
                }
            }
        }
        eligible[id] = true;
        if remaining[id] == 0 {
            ready.push(id);
        }
    }
    let mut pure = vec![false; input.len()];
    while let Some(id) = ready.pop() {
        check_cancel(cancel)?;
        pure[id] = true;
        for &user in &uses[id] {
            if !eligible[user] {
                continue;
            }
            remaining[user] -= 1;
            if remaining[user] == 0 {
                ready.push(user);
            }
        }
    }
    Ok(pure)
}

/// Keep only blocks reachable before a barrier and able to reach a
/// normal return. Every other edge targets the single residual call.
fn reduce(
    child: &mut JitBody,
    total_bodies: &[bool],
    budget: &mut Budget,
) -> Result<Vec<usize>, Error> {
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
                !total(op)
                    && !matches!(op, Op::Direct(call) if total_bodies.get(call.target)==Some(&true))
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

/// An ordinary call will poll on the residual edge. On the early exit
/// execute precisely the polls for that path before committing results.
/// Never move one past a loop, write, trap, safepoint or other effect.
fn finish(body: &mut JitBody, start: usize, budget: &mut Budget) -> Result<bool, Error> {
    let fragment = body.ssa.working.fragments.last().ok_or_else(exhausted)?;
    let mut todo = vec![(start, vec![fragment.call])];
    let mut incoming = BTreeMap::new();
    while let Some((b, mut path)) = todo.pop() {
        if b == fragment.residual {
            continue;
        }
        budget.spend(1 + path.len(), path.len() * 8 + 64)?;
        if let Some(prior) = incoming.get(&b) {
            if prior != &path {
                return Ok(false);
            }
            continue;
        }
        incoming.insert(b, path.clone());
        if b == fragment.success {
            continue;
        }
        let block = &mut body.blocks[b];
        if !control(&block.terminator) {
            return Ok(false);
        }
        for op in &block.instructions {
            budget.spend(1, 0)?;
            if let Op::Poll { pc } = *op {
                path.push(pc);
            } else if !total(op) {
                return Ok(false);
            }
        }
        block
            .instructions
            .retain(|op| !matches!(op, Op::Poll { .. }));
        for to in block.terminator.successors() {
            budget.spend(path.len() + 1, path.len() * 8 + 32)?;
            todo.push((to, path.clone()));
        }
    }
    let path = incoming.remove(&fragment.success).ok_or_else(exhausted)?;
    body.blocks[fragment.success]
        .instructions
        .splice(0..0, path.into_iter().map(|pc| Op::Poll { pc }));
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
        let cost = self.costs[site.target];
        self.budget.spend(cost.steps, cost.bytes)?;
        let mut region = child.clone();
        let blocks = reduce(&mut region, self.total, self.budget)?;
        if blocks.is_empty() {
            return Ok(false);
        }
        let cost = Cost::measure(&region).growth + 4;
        if cost > *growth {
            return Ok(false);
        }
        *growth -= cost;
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
                if !self.expand(body, at, (**child).clone(), 2, growth)? {
                    return Ok(false);
                }
            }
        }
        finish(body, range.start, self.budget)
    }

    /// Partial inlining pays for itself only when it exposes a fresh
    /// identity to scalar replacement. The caller keeps an ordinary
    /// call with the same evaluated arguments for all other paths.
    pub(super) fn guarded(
        &mut self,
        body: &mut JitBody,
        growth: &mut usize,
        skipped: &BTreeSet<usize>,
    ) -> Result<(), Error> {
        if self.depth == 0 || !escape::has_candidates(body) {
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
        for (b, block) in body.blocks.iter().enumerate() {
            for (i, op) in block.instructions.iter().enumerate() {
                if let Op::Direct(site) = op
                    && !skipped.contains(&site.pc)
                    && site.captures.is_none()
                    && body.ssa.working.scope(site.pc).is_none()
                    && splice::staged_at(body, b, i) == 0
                    && let Some(child) = self.input.get(site.target).and_then(Option::as_ref)
                    && child.overflow == body.overflow
                    && self.original_guards[site.target].is_some()
                    && JitCapacity::frame(body, site, child).is_some()
                    && site
                        .args
                        .deferred_roots(&body.ssa.operands)
                        .iter()
                        .any(|r| fresh.contains(r))
                {
                    sites.push(site.clone());
                }
            }
        }
        for site in sites {
            check_cancel(self.cancel)?;
            let Some(child) = self.input.get(site.target).and_then(Option::as_ref) else {
                continue;
            };
            let cost = self.costs[site.target];
            self.budget.spend(cost.steps, cost.bytes)?;
            let mut region = child.clone();
            let blocks = reduce(&mut region, self.total, self.budget)?;
            if blocks.is_empty() || Cost::measure(&region).growth + 4 > *growth {
                continue;
            }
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
