//! Prefer incoming closure bodies when all signature groups together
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
type Definition = (usize, u32);
// Some(input) predicts one formal. None pools the signature for local
// choices where the receiver can come from several inputs.
type Incoming<'a> = HashMap<(usize, Signature<'a>, Option<u32>), Vec<u32>>;

fn signature(ty: &Ty) -> Option<Signature<'_>> {
    let TyKind::Function { params, result } = ty.kind() else {
        return None;
    };
    Some((params.as_slice(), result.as_ref()))
}

// Keep one overflow witness. Propagating that witness also invalidates
// downstream groups, independently of the order of callers or cycles.
fn insert(group: &mut Vec<u32>, id: u32) -> bool {
    if group.len() > DISPATCH_LIMIT || group.contains(&id) {
        return false;
    }
    group.push(id);
    true
}

fn incoming_targets<'a>(
    program: &'a VerifiedCompactProgram,
    image: &[Option<JitBody>],
    requested: &HashSet<Signature<'_>>,
    cancel: &CancellationToken,
) -> Result<Incoming<'a>, ProjectionError> {
    let functions = &program.program().functions;
    let mut incoming = Incoming::new();
    let mut edges = HashMap::<Definition, Vec<Definition>>::new();
    let mut work = VecDeque::new();
    for (index, entry) in image.iter().enumerate() {
        check(cancel)?;
        let Some(body) = entry else { continue };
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
                        work.push_back(((index, site.dst), key, id.index() as u32));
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
                        if signature(ty).is_some_and(|key| requested.contains(&key)) {
                            edges
                                .entry((index, arg))
                                .or_default()
                                .push((site.target, input));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // Only a new target for this formal can teach its callees anything.
    // The queue carries IDs, never a live capture or a root location.
    while let Some((src, key, id)) = work.pop_front() {
        check(cancel)?;
        let Some(uses) = edges.get(&src) else {
            continue;
        };
        for &(target, input) in uses {
            check(cancel)?;
            if insert(incoming.entry((target, key, Some(input))).or_default(), id) {
                insert(incoming.entry((target, key, None)).or_default(), id);
                work.push_back(((target, input), key, id));
            }
        }
    }
    Ok(incoming)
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
                let input = ((value as usize) < body.param_count + body.ref_count).then_some(value);
                if let Some(group) = incoming.get(&(index, key, input)) {
                    from_input = input.is_some();
                    ids = group;
                }
            }
            if ids.len() > remaining {
                continue;
            }
            let group: Vec<_> = ids
                .iter()
                .filter_map(|&target| direct_call(program, locals, call, Some(target)))
                .collect();
            if !group.is_empty() {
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
