//! Prefer closure bodies reaching the receiver when all signature groups together
//! exceed the caller's dispatch budget. These are candidates, never a
//! proof. Every arm still checks the live tag and keeps the miss.

use super::{DISPATCH_LIMIT, Targets, calls::direct_call};
use crate::{
    native::{check, scalar::ProjectionError},
    program::CompactFunction,
    verify::VerifiedCompactProgram,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    ids::FunctionRef,
    jit::{
        CallSite, CallTarget, ClosureDispatch, ConstructorKind, Home, JitBody, JitInstruction,
        JitSlot, LeafExport, ScalarTerminator,
    },
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet, VecDeque};

type Signature<'a> = (&'a [Ty], &'a Ty);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Origin {
    Value(u32),
    // Join all returns once per body, independent of caller count.
    Result,
    // Preserve incoming predictions for opaque local loads where
    // the original SSA input is no longer known.
    Opaque,
}

type Definition<'a> = (usize, Signature<'a>, Origin);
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
            if let Origin::Value(input) = value {
                let body = image[index].as_ref().expect("projected use");
                if (input as usize) < body.param_count + body.ref_count {
                    self.offer((index, key, Origin::Opaque), id);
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
                Home::Scalar(_) | Home::Value(_) | Home::Local(_) => return None,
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
                        uses.push((src, (index, key, Origin::Value(dst))));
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
                    if requested.contains(&key) {
                        sources.insert(site.dst);
                        predictions.offer((index, key, Origin::Value(site.dst)), id.index() as u32);
                    }
                }
                JitInstruction::CopyRoot { dst, src } => {
                    if let Some(key) = relevant(*dst) {
                        sources.insert(*dst);
                        uses.push((*src, (index, key, Origin::Value(*dst))));
                    }
                }
                JitInstruction::Direct(site) => {
                    let Some(Some(child)) = image.get(site.target) else {
                        continue;
                    };
                    if let JitSlot::Root(dst) = site.result
                        && let Some(key) = relevant(dst)
                    {
                        sources.insert(dst);
                        edges
                            .entry((site.target, key, Origin::Result))
                            .or_default()
                            .push((index, key, Origin::Value(dst)));
                    }
                    for (input, arg) in site.forwarded_roots(body, child) {
                        check(cancel)?;
                        let slot = input as usize - child.param_count;
                        let ty = program
                            .function(FunctionRef::new(site.target))
                            .expect("projected target")
                            .refs[slot]
                            .semantic_type();
                        if let Some(key) = signature(ty).filter(|key| requested.contains(key)) {
                            uses.push((arg, (site.target, key, Origin::Value(input))));
                        }
                    }
                }
                _ => {}
            }
        }
        for block in &body.blocks {
            check(cancel)?;
            if let ScalarTerminator::Return {
                value: JitSlot::Root(src),
                ..
            } = block.terminator
                && let Some(key) = relevant(src)
            {
                uses.push((src, (index, key, Origin::Result)));
            }
        }
        // A heap load has no SSA edge to the earlier store. Keep the
        // signature's incoming predictions on that operand, even when
        // another arm of the same join has a known constructor. Resolve
        // after scanning all definitions so block order cannot matter.
        for (src, to) in uses.drain(..) {
            check(cancel)?;
            let tracked = (src as usize) < inputs || sources.contains(&src);
            let origin = if tracked {
                Origin::Value(src)
            } else {
                Origin::Opaque
            };
            edges.entry((index, to.1, origin)).or_default().push(to);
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

// All closure calls use the managed signature. Match the verified
// explicit bank lengths as well, independently of the hidden prefix.
// IDs belong to this projection, never to the persistent signature or
// the set of (possibly truncated) predictions.
type Exports<'a> = HashMap<(Signature<'a>, usize, usize), u32>;

fn request<'a>(exports: &mut Exports<'a>, key: Signature<'a>, call: CallSite) -> Option<u32> {
    if matches!(call.result, JitSlot::Group(..)) {
        return None;
    }
    let next = u32::try_from(exports.len()).ok()?.checked_add(1)?;
    let shape = (
        key,
        usize::from(call.args.roots),
        usize::from(call.args.scalars.count),
    );
    Some(*exports.entry(shape).or_insert(next))
}

fn mark_exports(
    program: &VerifiedCompactProgram,
    image: &mut [Option<JitBody>],
    exports: Exports<'_>,
    cancel: &CancellationToken,
) -> Result<(), ProjectionError> {
    if exports.is_empty() {
        return Ok(());
    }
    // Iterate every generated declaration, including those beyond the
    // overflow witness. Selection by a lease tag must never be truncated
    // to a prefix of declaration order.
    for (wire, (function, body)) in program.program().functions.iter().zip(image).enumerate() {
        check(cancel)?;
        let Some(body) = body else { continue };
        let Some(entry) = program.closure_entry(FunctionRef::new(wire)) else {
            continue;
        };
        if body.group_result.is_some() || body.scalar_receiver {
            continue;
        }
        let (refs, scalars) = entry.capture_counts();
        let key = (
            function.signature.params.as_slice(),
            &function.signature.result,
        );
        let shape = (key, body.ref_count - refs, body.param_count - scalars);
        if let Some(&signature) = exports.get(&shape)
            && let (Ok(refs), Ok(scalars)) = (refs.try_into(), scalars.try_into())
        {
            body.export_leaf = Some(LeafExport::Closure {
                signature,
                tag: 0,
                refs,
                scalars,
            });
        }
    }
    Ok(())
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
    // Under pressure, narrow all groups before selecting any. Even
    // repeated calls to one receiver can benefit from fewer guards.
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
    let mut exports = Exports::new();
    for (index, pressure) in callers {
        check(cancel)?;
        let body = image[index].as_mut().expect("projected closure caller");
        let function = function(index);
        let locals = [body.refs.len(), body.slots.len()];
        // One SSA value has a single signature and incoming set. Share
        // that prediction, never a live tag, captures or a call window.
        let mut selected = Vec::new();
        let mut remaining = DISPATCH_LIMIT;
        for op in body.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            check(cancel)?;
            let Some((call, value, key)) = receiver(op, &body.ssa.homes, function) else {
                continue;
            };
            let Some(mut ids) = targets.closures.get(&key) else {
                continue;
            };
            let candidates = ids.len();
            let previous = selected.iter().find(|(receiver, _)| *receiver == value);
            if let Some((_, group)) = previous {
                ids = *group;
            } else if pressure {
                let formal = (value as usize) < body.param_count + body.ref_count;
                if let Some(group) = incoming.get(&(index, key, Origin::Value(value))) {
                    ids = group;
                } else if !formal && let Some(group) = incoming.get(&(index, key, Origin::Opaque)) {
                    ids = group;
                }
            }
            let mut group: Vec<_> = if previous.is_some() || ids.len() <= remaining {
                ids.iter()
                    .filter_map(|&target| direct_call(program, locals, call, Some(target)))
                    .collect()
            } else {
                Vec::new()
            };
            let signature = if group.len() < candidates {
                request(&mut exports, key, call)
            } else {
                None
            };
            if !group.is_empty() || signature.is_some() {
                // Keep the original signature order when narrowing a set.
                // Block visitation and worklist arrival are not profiles.
                if pressure {
                    group.sort_unstable_by_key(|site| site.target);
                }
                if pressure && previous.is_none() && !group.is_empty() {
                    remaining -= ids.len();
                    selected.push((value, ids));
                }
                *op = JitInstruction::Dispatch(Box::new(ClosureDispatch {
                    call,
                    signature,
                    arms: group.into_boxed_slice(),
                }));
            }
        }
    }
    mark_exports(program, image, exports, cancel)
}
