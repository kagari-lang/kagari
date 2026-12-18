//! Choose exact calls once for the whole native pipeline. Expansion is
//! speculative at compile time only. A failed attempt discards all edits.
pub(super) mod prefix;
pub(super) mod splice;

use super::{Analysis, Binding, Budget, Graph, check_cancel, escape, footprint, values::snapshot};
use crate::compact::guards::Guards;
use crate::diagnostic::BackendCompileError as Error;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    decode_limits::MAX_INSTRUCTIONS,
    jit::{
        CallTarget, ClosureInputs, ConstructorKind, DirectCall, Home, JitBody,
        JitInstruction as Op, JitSlot, NativeEffect,
    },
};
#[cfg(feature = "jit-call-controls")]
use std::env;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

type Location = (usize, usize);

/// A prediction is not a binding. Follow only the unique SSA writer
/// through copies. Read captures from the live receiver at the call.
fn select(body: &JitBody, op: &Op, budget: &mut Budget) -> Result<Option<DirectCall>, Error> {
    let site = match op {
        Op::Direct(site) => return Ok(Some((**site).clone())),
        Op::Call(site) => *site,
        Op::Dispatch(group) => group.call,
        _ => return Ok(None),
    };
    if let CallTarget::Interface {
        implementation: Some(function),
        ..
    } = site.target
    {
        return Ok(Some(DirectCall {
            slot: None,
            scalar_receiver: false,
            pc: site.pc as usize,
            target: function.index(),
            args: site.args,
            result: site.result,
            captures: None,
        }));
    }
    let CallTarget::Closure(receiver) = site.target else {
        return Ok(None);
    };
    let mut src = receiver;
    'trace: loop {
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            budget.spend(1, 0)?;
            let init = match op {
                Op::CopyRoot { src: next, dst } if *dst == src => {
                    src = *next;
                    continue 'trace;
                }
                Op::Construct(site) => site,
                Op::Allocate(plan) => &plan.site,
                _ => continue,
            };
            if init.dst == src
                && let ConstructorKind::Closure(wire) = init.kind
            {
                return Ok(Some(DirectCall {
                    slot: None,
                    scalar_receiver: false,
                    pc: site.pc as usize,
                    target: wire.index(),
                    args: site.args,
                    result: site.result,
                    captures: Some(ClosureInputs {
                        receiver,
                        refs: init.args.roots,
                        scalars: init.args.scalars.count,
                        dispatch_tag: 0,
                    }),
                }));
            }
        }
        return Ok(None);
    }
}

#[derive(Clone, Copy, Default)]
struct Cost {
    steps: usize,
    bytes: usize,
    growth: usize,
}

impl Cost {
    fn measure(body: &JitBody) -> Self {
        let (steps, bytes) = footprint(body);
        let growth = body
            .blocks
            .iter()
            .map(|b| {
                b.instructions.len()
                    + 1
                    + b.parameters
                        .get(&body.ssa.joins)
                        .map_or(0, |j| j.input_count())
                    + b.terminator.successors().count()
            })
            .sum::<usize>()
            + body.ref_count
            + body.param_count;
        Self {
            steps,
            bytes,
            growth,
        }
    }
}

/// Charge at least the cloned instructions and edge arguments, even
/// for expansions with many exits or inserted argument copies. Static
/// tables and declaration bytes count towards preparation work and
/// storage. They do not execute once per element at the call site.
fn added_operations(before: &JitBody, after: &JitBody) -> usize {
    let count = |body: &JitBody| {
        body.blocks
            .iter()
            .map(|b| b.instructions.len())
            .sum::<usize>()
            + body
                .ssa
                .joins
                .iter()
                .map(|j| j.input_count())
                .sum::<usize>()
    };
    count(after).saturating_sub(count(before))
}

fn escapes_in_same_block(body: &JitBody, block: usize, after: usize, dst: u32) -> bool {
    let mut tracked = dst;
    for op in &body.blocks[block].instructions[after + 1..] {
        match op {
            Op::CopyRoot { dst: next, src } if *src == tracked => tracked = *next,
            Op::StageRoot { src, .. } if *src == tracked => return true,
            Op::Field { receiver, .. } if *receiver == tracked => return false,
            _ => {
                if let Some(args) = snapshot(op) {
                    let used = if args.deferred {
                        args.deferred_roots(&body.ssa.operands).contains(&tracked)
                    } else if args.roots != 0 {
                        matches!(
                            body.ssa.homes.get(tracked as usize),
                            Some(Home::Root(slot))
                                if *slot >= args.ref_base
                                    && *slot < args.ref_base.saturating_add(args.roots)
                        )
                    } else {
                        false
                    };
                    if used {
                        return matches!(op, Op::Construct(_) | Op::Allocate(_));
                    }
                }
            }
        }
    }
    false
}

struct Expander<'a> {
    input: &'a [Option<JitBody>],
    costs: &'a [Cost],
    facts: &'a Analysis,
    original_guards: &'a [Option<Arc<Guards>>],
    total: &'a [bool],
    index: usize,
    depth: usize,
    budget: &'a mut Budget,
    cancel: &'a CancellationToken,
}

impl Expander<'_> {
    /// Nested transfers must either disappear, or still be executable
    /// against the very same original scalar frame on a recursive edge.
    fn expand(
        &mut self,
        body: &mut JitBody,
        (block, pos): Location,
        site: DirectCall,
        depth: usize,
        growth: &mut usize,
    ) -> Result<bool, Error> {
        check_cancel(self.cancel)?;
        let Some(child) = self.input.get(site.target).and_then(Option::as_ref) else {
            return Ok(false);
        };
        let Some(guards) = &self.original_guards[site.target] else {
            return Ok(false);
        };
        let cost = self.costs[site.target];
        if cost.growth > *growth
            || depth > self.depth
            || site.args.roots != 0 && !site.args.deferred
            || child.overflow != body.overflow
        {
            return Ok(false);
        }
        self.budget
            .spend(cost.steps, cost.bytes + cost.steps * 64)?;
        let mut nested = Vec::new();
        for (b, block) in child.blocks.iter().enumerate() {
            check_cancel(self.cancel)?;
            if block.staged_entry != 0 {
                return Ok(false);
            }
            for (i, op) in block.instructions.iter().enumerate() {
                if snapshot(op).is_some_and(|a| a.roots != 0 && !a.deferred) {
                    return Ok(false);
                }
                match op {
                    Op::Direct(child_call)
                        if site.target == self.index
                            && child_call.target == self.index
                            && !child.banked()
                            && depth >= self.depth.min(2) => {}
                    Op::Call(_) | Op::Dispatch(_) | Op::Direct(_) => nested.push((b, i)),
                    _ if escape::constructor(op).is_some() => {}
                    _ if guards.effect(op) == NativeEffect::Runtime => return Ok(false),
                    _ => {}
                }
            }
        }
        *growth -= cost.growth;
        let Some(range) = splice::apply(body, child, &site, block, pos, None) else {
            return Ok(false);
        };
        for (b, i) in nested.into_iter().rev() {
            let at = (b + range.start, i);
            let Some(call) = select(body, &body.blocks[at.0].instructions[i], self.budget)? else {
                return Ok(false);
            };
            if !self.expand(body, at, call, depth + 1, growth)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Prefer work inside loops and calls that expose aggregate arguments,
    /// then smaller bodies. Site order breaks ties reproducibly.
    fn candidates(&mut self, body: &JitBody) -> Result<Vec<DirectCall>, Error> {
        let dom = &self.facts.dominance;
        let mut loops = BTreeSet::new();
        for (i, b) in body.blocks.iter().enumerate() {
            if b.terminator.is_latch() {
                let head = b.terminator.successors().next().expect("latch target");
                let mut todo = vec![i];
                while let Some(at) = todo.pop() {
                    self.budget.spend(1, 48)?;
                    if dom.dominates(head, at) && loops.insert(at) && at != head {
                        todo.extend(dom.predecessors[at].iter().filter_map(|&id| {
                            ((id as usize) < body.blocks.len()).then_some(id as usize)
                        }));
                    }
                }
            }
        }
        let mut sites = Vec::new();
        for (b, block) in body.blocks.iter().enumerate() {
            check_cancel(self.cancel)?;
            for op in &block.instructions {
                let Some(site) = select(body, op, self.budget)? else {
                    continue;
                };
                let Some(cost) = self.costs.get(site.target) else {
                    continue;
                };
                if cost.growth == 0 || cost.growth > self.budget.growth {
                    continue;
                }
                self.budget.spend(1, 128)?;
                let key = (
                    !loops.contains(&b),
                    site.args.roots == 0 && site.captures.is_none() && !matches!(op, Op::Call(_)),
                    cost.growth,
                    site.pc,
                );
                sites.push((key, site));
            }
        }
        sites.sort_unstable_by_key(|&(key, _)| key);
        Ok(sites.into_iter().map(|(_, s)| s).collect())
    }

    fn transform(&mut self) -> Result<Option<(JitBody, Analysis)>, Error> {
        let original = self.input[self.index].as_ref().expect("present source");
        let cost = self.costs[self.index];
        let sites = if self.depth == 0 {
            Vec::new()
        } else {
            self.candidates(original)?
        };
        if sites.is_empty() && !escape::has_candidates(original) {
            return Ok(None);
        }
        self.budget.spend(cost.steps, cost.bytes)?;
        let mut skipped = BTreeSet::new();
        let mut partial_skipped = BTreeSet::new();
        loop {
            let mut body = original.clone();
            let mut remaining = self.budget.growth;
            let mut queue = VecDeque::from(sites.clone());
            let mut tried = BTreeSet::new();
            while let Some(site) = queue.pop_front() {
                check_cancel(self.cancel)?;
                tried.insert(site.pc);
                if skipped.contains(&site.pc) || self.costs[site.target].growth > remaining {
                    continue;
                }
                let Some(child) = self.input.get(site.target).and_then(Option::as_ref) else {
                    skipped.insert(site.pc);
                    continue;
                };
                if self.original_guards[site.target].is_none()
                    || (site.args.roots != 0 && !site.args.deferred)
                    || child.overflow != body.overflow
                {
                    skipped.insert(site.pc);
                    continue;
                }
                let location = body.blocks.iter().enumerate().find_map(|(b, block)| {
                    block
                        .instructions
                        .iter()
                        .position(|op| {
                            matches!(op, Op::Direct(_) | Op::Dispatch(_) | Op::Call(_))
                                && super::origin(op) == Some(site.pc)
                        })
                        .map(|i| (b, i))
                });
                let Some(at) = location else { continue };
                if splice::staged_at(&body, at.0, at.1) != 0
                    && child
                        .blocks
                        .iter()
                        .flat_map(|b| &b.instructions)
                        .any(Op::consumes_window)
                {
                    skipped.insert(site.pc);
                    continue;
                }
                if let JitSlot::Root(dst) = site.result
                    && escape::has_candidates(child)
                    && escapes_in_same_block(&body, at.0, at.1, dst)
                {
                    skipped.insert(site.pc);
                    continue;
                }
                let (steps, bytes) = footprint(&body);
                self.budget.spend(steps, bytes)?;
                let mut candidate = body.clone();
                let mut growth = remaining;
                if self.expand(&mut candidate, at, site.clone(), 1, &mut growth)?
                    && let Some(left) = remaining.checked_sub(added_operations(&body, &candidate))
                {
                    body = candidate;
                    remaining = growth.min(left);
                    if let JitSlot::Root(_) = site.result {
                        // A factory can expose the exact definition of a
                        // previously dynamic callee through arbitrary copies.
                        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
                            if matches!(op, Op::Call(_) | Op::Dispatch(_))
                                && let Some(pc) = super::origin(op)
                                && pc < MAX_INSTRUCTIONS
                                && !tried.contains(&pc)
                                && let Some(call) = select(&body, op, self.budget)?
                            {
                                tried.insert(pc);
                                queue.push_back(call);
                            }
                        }
                    }
                }
            }
            self.guarded(&mut body, &mut remaining, &partial_skipped)?;
            let expanded = !body.ssa.working.scopes.is_empty();
            if !expanded && !escape::has_candidates(&body) {
                return Ok(None);
            }
            let mut facts =
                Analysis::derive(&body, self.input, self.index, self.budget, self.cancel)?;
            let before = footprint(&body).0;
            let (changed, sinks) =
                escape::replace(&mut body, original, &facts, self.budget, self.cancel)?;
            // A partial copy earns its keep only by sinking an allocation
            // to the very same residual call.
            let old = partial_skipped.len();
            for f in &body.ssa.working.fragments {
                if !sinks.contains(&f.residual) {
                    partial_skipped.insert(f.call);
                }
            }
            if partial_skipped.len() != old {
                self.budget.spend(cost.steps, cost.bytes)?;
                continue;
            }
            if changed {
                // Scalar replacement can introduce local roots, definitions
                // and join rows even with expansion disabled. Reject this
                // speculative transaction before publishing any of them.
                let extra = footprint(&body).0.saturating_sub(before);
                let Some(left) = remaining.checked_sub(extra) else {
                    return Ok(None);
                };
                remaining = left;
                facts = Analysis::derive(&body, self.input, self.index, self.budget, self.cancel)?;
            } else if !expanded {
                return Ok(None);
            }
            // A nested operation that still needs its own physical frame
            // must keep its original call. Retry only the independent sites.
            let mut rejected = BTreeSet::new();
            for op in body.blocks.iter().flat_map(|b| &b.instructions) {
                if facts.needs_frame(&body, self.index, op)
                    && let Some(key) = super::origin(op)
                {
                    rejected.insert(body.ssa.working.physical(key));
                }
            }
            if rejected.is_empty() {
                if !facts.recoverable(&body, self.index) {
                    return Ok(None);
                }
                self.budget.growth = remaining;
                return Ok(Some((body, facts)));
            }
            // Giving a consuming call its physical frame can make an
            // earlier producer movable. Retry producers before giving up
            // both sides of a data dependence in the same round.
            let mut consumed = BTreeSet::new();
            let mut copies = vec![];
            for op in original.blocks.iter().flat_map(|b| &b.instructions) {
                if let Op::CopyRoot { dst, src } = *op {
                    copies.push((src, dst));
                }
                if let Some(pc) = super::origin(op)
                    && rejected.contains(&pc)
                    && let Some(args) = snapshot(op)
                {
                    consumed.extend(args.deferred_roots(&original.ssa.operands).iter().copied());
                }
            }
            loop {
                let old = consumed.len();
                self.budget.spend(copies.len(), 0)?;
                for &(src, dst) in &copies {
                    if consumed.contains(&dst) {
                        consumed.insert(src);
                    }
                }
                if consumed.len() == old {
                    break;
                }
            }
            let old = skipped.len();
            let deferred = sites
                .iter()
                .filter_map(|s| match s.result {
                    JitSlot::Root(id) if consumed.contains(&id) => Some(s.pc),
                    _ => None,
                })
                .collect::<BTreeSet<_>>();
            skipped.extend(rejected.difference(&deferred).copied());
            if old == skipped.len() {
                skipped.extend(rejected);
            }
            if old == skipped.len() {
                return Ok(None);
            }
            self.budget.spend(cost.steps, cost.bytes)?;
        }
    }
}

impl Graph<'_> {
    pub(super) fn expand(
        &mut self,
        binding: Binding,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let depth = if binding == Binding::Current {
            self.config.inline_depth.min(16)
        } else {
            0
        };
        #[cfg(feature = "jit-call-controls")]
        let depth = if env::var_os("KAGARI_JIT_NO_INLINE").is_some() {
            0
        } else {
            depth
        };
        #[cfg(feature = "jit-call-controls")]
        if let Some(cap) = env::var("KAGARI_JIT_INLINE_BUDGET")
            .ok()
            .and_then(|limit| limit.parse::<usize>().ok())
        {
            for budget in &mut self.budgets {
                budget.growth = budget.growth.min(cap);
            }
        }
        let total = if depth == 0 {
            vec![]
        } else {
            prefix::pure_bodies(self.input, cancel)?
        };
        let costs = self
            .input
            .iter()
            .map(|b| b.as_ref().map_or_else(Cost::default, Cost::measure))
            .collect::<Vec<_>>();
        // Callees always come from the canonical image, independent
        // of which wire happened to be optimized first.
        let original_guards = self
            .facts
            .iter()
            .map(|f| f.as_ref().map(|f| Arc::clone(&f.guards)))
            .collect::<Vec<_>>();
        for (index, budget) in self.budgets.iter_mut().enumerate() {
            check_cancel(cancel)?;
            if self.bodies[index].is_none() {
                continue;
            }
            let mut pass = Expander {
                input: self.input,
                costs: &costs,
                total: &total,
                facts: self.facts[index].as_ref().expect("available body"),
                original_guards: &original_guards,
                index,
                depth,
                budget,
                cancel,
            };
            match pass.transform() {
                Ok(Some((body, facts))) => {
                    self.requires_current[index] = !body.ssa.working.scopes.is_empty();
                    self.bodies[index] = Some(body);
                    self.facts[index] = Some(facts);
                }
                Ok(None) => {}
                Err(e) if e.is_unsupported() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
