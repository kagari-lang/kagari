//! Prefer closure bodies reaching the receiver when all signature groups together
//! exceed the caller's dispatch budget. These are candidates, never a
//! proof. Every arm still checks the live tag and keeps the miss.

use super::{DISPATCH_LIMIT, Targets, substitute::direct_call};
use crate::{
    native::{check, scalar::ProjectionError},
    program::CompactFunction,
    verify::VerifiedCompactProgram,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    ids::FunctionRef,
    jit::{CallSite, CallTarget, ClosureDispatch, ConstructorKind, Home, JitBody, JitInstruction},
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet, VecDeque};

type Signature<'a> = (&'a [Ty], &'a Ty);
// Some(value) predicts one definition. None preserves incoming predictions
// for opaque local loads where the original SSA input is no longer known.
type Definition<'a> = (usize, Signature<'a>, Option<u32>);
type Incoming<'a> = HashMap<Definition<'a>, Vec<u32>>;

fn signature(ty: &Ty) -> Option<Signature<'_>> {
    let TyKind::Function { params, result } = ty.kind() else {
        return None;
    };
    Some((params.as_slice(), result.as_ref()))
}

#[derive(Default)]
struct Predictions<'a> {
    targets: Incoming<'a>,
    work: VecDeque<(Definition<'a>, u32)>,
}

impl<'a> Predictions<'a> {
    // Keep one overflow witness. Admit before queuing, so a wide join
    // with repeated inputs cannot enqueue the same change per edge.
    fn offer(&mut self, at: Definition<'a>, id: u32) {
        let group = self.targets.entry(at).or_default();
        if group.len() <= DISPATCH_LIMIT && !group.contains(&id) {
            group.push(id);
            self.work.push_back((at, id));
        }
    }

    fn propagate(
        mut self,
        image: &[Option<JitBody>],
        edges: HashMap<Definition<'a>, Vec<Definition<'a>>>,
        cancel: &CancellationToken,
    ) -> Result<Incoming<'a>, ProjectionError> {
        // A formal feeds both its own uses and the body's opaque loads.
        // The queue carries IDs, never live captures or root locations.
        while let Some((src, id)) = self.work.pop_front() {
            check(cancel)?;
            let (index, key, value) = src;
            if let Some(input) = value {
                let body = image[index].as_ref().expect("projected use");
                if (input as usize) < body.param_count + body.ref_count {
                    self.offer((index, key, None), id);
                }
            }
            if let Some(consumers) = edges.get(&src) {
                for &to in consumers {
                    check(cancel)?;
                    self.offer(to, id);
                }
            }
        }
        Ok(self.targets)
    }
}

fn incoming_targets<'a>(
    program: &'a VerifiedCompactProgram,
    image: &[Option<JitBody>],
    requested: &HashSet<Signature<'_>>,
    cancel: &CancellationToken,
) -> Result<Incoming<'a>, ProjectionError> {
    let functions = &program.program().functions;
    let mut predictions = Predictions::default();
    let mut edges = HashMap::<Definition, Vec<Definition>>::new();
    let mut sources = HashSet::new();
    let mut uses = Vec::new();
    for (index, entry) in image.iter().enumerate() {
        check(cancel)?;
        let Some(body) = entry else { continue };
        let function = program
            .function(FunctionRef::new(index))
            .expect("projected caller");
        let inputs = body.param_count + body.ref_count;
        sources.clear();
        let relevant = |id: u32| {
            let slot = match body.ssa.homes[id as usize] {
                Home::Root(slot) | Home::RootWindow(slot) => slot,
                Home::Scalar(_) => return None,
            };
            signature(function.refs[usize::from(slot)].semantic_type())
                .filter(|key| requested.contains(key))
        };
        for join in &body.ssa.joins {
            check(cancel)?;
            for (dst, inputs) in join.columns() {
                check(cancel)?;
                if let Some(key) = relevant(dst) {
                    sources.insert(dst);
                    for &src in inputs {
                        check(cancel)?;
                        uses.push((src, (index, key, Some(dst))));
                    }
                }
            }
        }
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            check(cancel)?;
            match op {
                JitInstruction::Construct(site) => {
                    let ConstructorKind::Closure(id) = site.kind else {
                        continue;
                    };
                    let ty = &functions[id.index()].signature;
                    let key = (ty.params.as_slice(), &ty.result);
                    if requested.contains(&key) && program.closure_entry(id).is_some() {
                        sources.insert(site.dst);
                        predictions.offer((index, key, Some(site.dst)), id.index() as u32);
                    }
                }
                JitInstruction::CopyRoot { dst, src } => {
                    if let Some(key) = relevant(*dst) {
                        sources.insert(*dst);
                        uses.push((*src, (index, key, Some(*dst))));
                    }
                }
                JitInstruction::Direct(site) => {
                    let Some(Some(child)) = image.get(site.target) else {
                        continue;
                    };
                    for (input, arg) in site.forwarded_roots(body, child) {
                        check(cancel)?;
                        let slot = input as usize - child.param_count;
                        let ty = program
                            .function(FunctionRef::new(site.target))
                            .expect("projected target")
                            .refs[slot]
                            .semantic_type();
                        if let Some(key) = signature(ty).filter(|key| requested.contains(key)) {
                            uses.push((arg, (site.target, key, Some(input))));
                        }
                    }
                }
                _ => {}
            }
        }
        // A heap load has no SSA edge to the earlier store. Keep the
        // signature's incoming predictions on that operand, even when
        // another arm of the same join has a known constructor. Resolve
        // after scanning all definitions so block order cannot matter.
        for (src, to) in uses.drain(..) {
            check(cancel)?;
            let tracked = (src as usize) < inputs || sources.contains(&src);
            edges
                .entry((index, to.1, tracked.then_some(src)))
                .or_default()
                .push(to);
        }
    }
    predictions.propagate(image, edges, cancel)
}

fn receiver<'a>(
    op: &JitInstruction,
    homes: &[Home],
    function: &'a CompactFunction,
) -> Option<(CallSite, u32, Signature<'a>)> {
    let JitInstruction::Call(call) = op else {
        return None;
    };
    let CallTarget::Closure(receiver) = call.target else {
        return None;
    };
    let Home::Root(slot) = homes[receiver as usize] else {
        return None;
    };
    let ty = function.refs[usize::from(slot)].semantic_type();
    Some((*call, receiver, signature(ty)?))
}

pub(super) fn specialize(
    program: &VerifiedCompactProgram,
    image: &mut [Option<JitBody>],
    targets: &Targets<'_>,
    cancel: &CancellationToken,
) -> Result<(), ProjectionError> {
    let function = |index| {
        program
            .function(FunctionRef::new(index))
            .expect("projected caller")
    };
    let mut requested = HashSet::new();
    // A group of five fits alone, but two such sites cannot both
    // enumerate it. Compute demand before spending on the first site.
    let mut callers = Vec::new();
    let mut signatures = Vec::new();
    for (index, entry) in image.iter().enumerate() {
        check(cancel)?;
        let Some(body) = entry else { continue };
        signatures.clear();
        let mut demand = 0;
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            check(cancel)?;
            if let Some((_, _, key)) = receiver(op, &body.ssa.homes, function(index))
                && let Some(ids) = targets.closures.get(&key)
            {
                if demand <= DISPATCH_LIMIT {
                    demand += ids.len();
                    signatures.push(key);
                } else {
                    requested.insert(key);
                }
            }
        }
        if demand > DISPATCH_LIMIT {
            requested.extend(signatures.iter().copied());
        }
        if demand > 0 {
            callers.push((index, demand > DISPATCH_LIMIT));
        }
    }
    let incoming = if requested.is_empty() {
        Incoming::new()
    } else {
        incoming_targets(program, image, &requested, cancel)?
    };
    for (index, pressure) in callers {
        check(cancel)?;
        let body = image[index].as_mut().expect("projected closure caller");
        let function = function(index);
        let locals = [body.refs.len(), body.slots.len()];
        let mut remaining = DISPATCH_LIMIT;
        for op in body.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            check(cancel)?;
            let Some((call, value, key)) = receiver(op, &body.ssa.homes, function) else {
                continue;
            };
            let Some(mut ids) = targets.closures.get(&key) else {
                continue;
            };
            let mut from_input = false;
            if pressure {
                let formal = (value as usize) < body.param_count + body.ref_count;
                if let Some(group) = incoming.get(&(index, key, Some(value))) {
                    from_input = formal;
                    ids = group;
                } else if !formal && let Some(group) = incoming.get(&(index, key, None)) {
                    ids = group;
                }
            }
            if ids.len() > remaining {
                continue;
            }
            let mut group: Vec<_> = ids
                .iter()
                .filter_map(|&target| direct_call(program, locals, call, Some(target)))
                .collect();
            if !group.is_empty() {
                // Keep the original signature order when narrowing a set.
                // Block visitation and worklist arrival are not profiles.
                if pressure {
                    group.sort_unstable_by_key(|site| site.target);
                }
                remaining -= group.len();
                *op = JitInstruction::Dispatch(ClosureDispatch {
                    arms: group.into_boxed_slice(),
                    from_input,
                });
            }
        }
    }
    Ok(())
}
