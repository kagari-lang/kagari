//! When a signature is too common to enumerate, prefer closure bodies
//! actually passed to the caller of a dynamic site. These are candidates,
//! never a proof. Every arm still checks the live tag and keeps the miss.

use super::{DISPATCH_LIMIT, Targets, substitute::direct_call};
use crate::{
    native::{check, scalar::ProjectionError},
    verify::VerifiedCompactProgram,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallTarget, ClosureDispatch, ConstructorKind, Home, InlineCall, JitBody, JitInstruction,
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::HashMap;

type Signature<'a> = (&'a [Ty], &'a Ty);
// Some(input) predicts one formal. None pools the signature for local
// choices where the receiver can come from several inputs.
type Incoming<'a> = HashMap<(usize, Signature<'a>, Option<u32>), Vec<u32>>;

// Only overfull signatures need another scan. Use SSA definitions, never
// the last physical slot write or the first N declarations in the product.
fn incoming_targets<'a>(
    program: &'a VerifiedCompactProgram,
    image: &[Option<JitBody>],
    targets: &Targets<'_>,
    cancel: &CancellationToken,
) -> Result<Incoming<'a>, ProjectionError> {
    let functions = &program.program().functions;
    let mut incoming = HashMap::new();
    for body in image.iter().flatten() {
        check(cancel)?;
        let mut made = HashMap::new();
        let ops = || body.blocks.iter().flat_map(|b| &b.instructions);
        for op in ops() {
            check(cancel)?;
            if let JitInstruction::Construct(site) = op
                && let ConstructorKind::Closure(id) = site.kind
            {
                let signature = &functions[id.index()].signature;
                let key = (signature.params.as_slice(), &signature.result);
                if targets
                    .closures
                    .get(&key)
                    .is_some_and(|g| g.len() > DISPATCH_LIMIT)
                {
                    made.insert(site.dst, (id.index() as u32, key));
                }
            }
        }
        if made.is_empty() {
            continue;
        }
        for op in ops() {
            check(cancel)?;
            let JitInstruction::Direct(site) = op else {
                continue;
            };
            let Some(Some(child)) = image.get(site.target) else {
                continue;
            };
            for (input, arg) in site.forwarded_roots(body, child) {
                check(cancel)?;
                let Some(&(id, signature)) = made.get(&arg) else {
                    continue;
                };
                for receiver in [Some(input), None] {
                    let group = incoming
                        .entry((site.target, signature, receiver))
                        .or_insert_with(Vec::new);
                    if group.len() <= DISPATCH_LIMIT && !group.contains(&id) {
                        group.push(id);
                    }
                }
            }
        }
    }
    Ok(incoming)
}

pub(super) fn specialize(
    program: &VerifiedCompactProgram,
    image: &mut [Option<JitBody>],
    targets: &Targets<'_>,
    cancel: &CancellationToken,
) -> Result<(), ProjectionError> {
    let incoming = if targets
        .closures
        .values()
        .any(|ids| ids.len() > DISPATCH_LIMIT)
    {
        incoming_targets(program, image, targets, cancel)?
    } else {
        HashMap::new()
    };
    let functions = &program.program().functions;
    for (index, entry) in image.iter_mut().enumerate() {
        let Some(body) = entry else { continue };
        check(cancel)?;
        let mut remaining = DISPATCH_LIMIT;
        for op in body.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            check(cancel)?;
            let JitInstruction::Call(call) = op else {
                continue;
            };
            let CallTarget::Closure(receiver) = call.target else {
                continue;
            };
            let Home::Root(slot) = body.ssa.homes[receiver as usize] else {
                continue;
            };
            let function = &functions[index];
            let TyKind::Function { params, result } =
                function.refs[usize::from(slot)].semantic_type().kind()
            else {
                continue;
            };
            if call.self_tail || params.len() > InlineCall::MAX_ARGS {
                continue;
            }
            let signature = (params.as_slice(), result.as_ref());
            let Some(mut ids) = targets.closures.get(&signature) else {
                continue;
            };
            let mut from_input = false;
            if ids.len() > DISPATCH_LIMIT {
                // Even an exactly bound argument needs a guarded route
                // when the caller cannot expand this body.
                let input =
                    ((receiver as usize) < body.param_count + body.ref_count).then_some(receiver);
                let Some(candidates) = incoming.get(&(index, signature, input)) else {
                    continue;
                };
                from_input = input.is_some();
                ids = candidates;
            }
            if ids.len() > remaining {
                continue;
            }
            let group: Vec<_> = ids
                .iter()
                .filter_map(|&target| direct_call(program, function, *call, Some(target)))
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
