//! Scalar replacement of fresh objects. Guarded private arguments
//! use a separate proof from complete, installed call expansions.
//! Accept only fresh results with a single definition and a complete
//! accounting of the original reads. No object can be reconstructed
//! at a transfer, even if it never escapes through an argument.
pub mod guard;

use super::effects::Summary;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    jit::{
        ConstructorKind, DirectCall, FieldLayout, FieldShape, Home, JitBody, JitInstruction,
        JitSlot, NativeEffect, ScalarTerminator, Transfer,
    },
    roots::{LocalRoots, Point},
};
use std::collections::{BTreeMap, BTreeSet};

/// Bind the caller's unique home to the fields of the returned struct.
/// The producer ID comes from the caller's complete expansion list.
pub struct Replacement {
    pub producer: usize,
    pub home: u16,
    pub words: usize,
}

struct Candidate {
    replacement: Replacement,
    remaining: u32,
}

/// Select single-writer local homes after expansion. Supply only complete
/// direct expansions, including instructions in blocks ending in traps.
/// A terminal call already commits in order. A selected factory must
/// switch to that same mode when its final allocation disappears.
pub fn promote<'a>(
    body: &JitBody,
    bodies: &[Option<JitBody>],
    summary: impl Fn(usize) -> &'a Summary,
    caller: usize,
    factories: impl Iterator<Item = (usize, &'a DirectCall)>,
    terminal: &BTreeSet<usize>,
    cancel: &CancellationToken,
) -> Result<Vec<Replacement>, Cancelled> {
    let mut selected = Vec::new();
    let Some(roots) = &body.ssa.local_roots else {
        return Ok(selected);
    };
    let mut candidates = BTreeMap::new();
    for (producer, call) in factories {
        cancel.check()?;
        if let JitSlot::Root(id) = call.result
            && let Some(home) = unique_home(body, id)
            && let Some(count) = returned_fields(call, bodies, &summary)
        {
            candidates.insert(
                id,
                Candidate {
                    replacement: Replacement {
                        producer,
                        home,
                        words: count,
                    },
                    remaining: roots.usage[usize::from(home)].reads,
                },
            );
        }
    }
    if candidates.is_empty() {
        return Ok(selected);
    }

    let guards = &summary(caller).guards;
    let mut transfers = BTreeSet::new();
    for block in &body.blocks {
        cancel.check()?;
        for op in &block.instructions {
            cancel.check()?;
            if let Some(id) = field_receiver(op) {
                consume(&mut candidates, id);
            } else if let JitInstruction::Direct(site) = op
                && terminal.contains(&site.pc)
            {
                for (slot, &id) in site
                    .args
                    .deferred_roots(&body.ssa.operands)
                    .iter()
                    .enumerate()
                {
                    cancel.check()?;
                    if candidates.contains_key(&id) && field_parameter(bodies, site.target, slot) {
                        consume(&mut candidates, id);
                    }
                }
            } else if guards.effect(op) == NativeEffect::Runtime
                && let Some(pc) = transfer_pc(op)
            {
                transfers.insert(Point::before(pc));
            }
        }
    }

    // A single write and a matching count of field uses leave no original
    // read for a copy, return, identity test, capture or value store.
    let exposed = exposed_homes(&roots.map, &transfers, cancel)?;
    for candidate in candidates.into_values() {
        cancel.check()?;
        let home = usize::from(candidate.replacement.home);
        if candidate.remaining == 0 && exposed[home / 64] & (1 << (home % 64)) == 0 {
            selected.push(candidate.replacement);
        }
    }
    Ok(selected)
}

fn consume(candidates: &mut BTreeMap<u32, Candidate>, id: u32) {
    if let Some(candidate) = candidates.get_mut(&id) {
        if let Some(remaining) = candidate.remaining.checked_sub(1) {
            candidate.remaining = remaining;
        } else {
            candidates.remove(&id);
        }
    }
}

fn unique_home(body: &JitBody, id: u32) -> Option<u16> {
    let Home::Root(home) = body.ssa.homes[id as usize] else {
        return None;
    };
    let slot = usize::from(home);
    let usage = body.ssa.local_roots.as_ref()?.usage[slot];
    (slot >= body.ref_count && usage.writes == 1 && usage.reads != 0).then_some(home)
}

// Each forwarding layer returns its last operation directly. Complete
// expansion bounds this walk and includes every possible failing prefix.
fn returned_fields<'a, 'b>(
    mut call: &'b DirectCall,
    bodies: &'b [Option<JitBody>],
    summary: impl Fn(usize) -> &'a Summary,
) -> Option<usize> {
    loop {
        if call.captures.is_some() {
            return None;
        }
        let body = bodies[call.target].as_ref()?;
        let [block] = body.blocks.as_slice() else {
            return None;
        };
        let ScalarTerminator::Return {
            value: JitSlot::Root(id),
            ..
        } = block.terminator
        else {
            return None;
        };
        unique_home(body, id)?;
        let (last, prefix) = block.instructions.split_last()?;
        for op in prefix {
            let effect = match op {
                JitInstruction::Direct(child) if child.captures.is_none() => {
                    summary(child.target).effect()
                }
                _ => summary(call.target).guards.effect(op),
            };
            if effect == NativeEffect::Runtime {
                return None;
            }
        }
        match last {
            JitInstruction::Direct(next) if next.result == JitSlot::Root(id) => call = next,
            JitInstruction::Allocate(plan)
                if plan.site.dst == id
                    && plan.site.kind == ConstructorKind::Struct
                    && !plan.site.requires_host_check =>
            {
                let args = plan.site.args;
                return Some(usize::from(args.roots) + usize::from(args.scalars.count));
            }
            _ => return None,
        }
    }
}

fn field_receiver(op: &JitInstruction) -> Option<u32> {
    match *op {
        JitInstruction::Field {
            receiver,
            layout:
                FieldLayout {
                    shape: FieldShape::Struct { .. },
                    ..
                },
            transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_) | Transfer::WriteScalar(_),
            ..
        } => Some(receiver),
        _ => None,
    }
}

// Each pending argument belongs to a complete expansion, so the copied
// graph already bounds the walk. A forwarding read is accounted for only
// if every use of that particular child input is itself a field access.
fn field_parameter(bodies: &[Option<JitBody>], target: usize, slot: usize) -> bool {
    let mut pending = vec![(target, slot)];
    while let Some((target, slot)) = pending.pop() {
        let body = bodies[target].as_ref().expect("terminal expansion");
        let Some(facts) = &body.ssa.local_roots else {
            return false;
        };
        let usage = facts.usage[slot];
        if usage.writes != 0 || usage.reads == 0 {
            return false;
        }
        let input = (body.param_count + slot) as u32;
        let mut accounted = 0;
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            if field_receiver(op) == Some(input) {
                accounted += 1;
            } else if let JitInstruction::Direct(site) = op
                && site.captures.is_none()
            {
                let args = site.args.deferred_roots(&body.ssa.operands);
                for (index, &id) in args.iter().enumerate() {
                    if id == input {
                        pending.push((site.target, index));
                        accounted += 1;
                    }
                }
            }
        }
        if accounted != usage.reads {
            return false;
        }
    }
    true
}

// Query each run once, even when many transfers see the same live set.
fn exposed_homes(
    roots: &LocalRoots,
    transfers: &BTreeSet<Point>,
    cancel: &CancellationToken,
) -> Result<Vec<u64>, Cancelled> {
    let mut masks = Vec::with_capacity(roots.lanes.len());
    for lane in &roots.lanes {
        cancel.check()?;
        let mut live = 0;
        let mut previous = None;
        for run in lane {
            cancel.check()?;
            if run.live != 0
                && transfers
                    .range(..=run.through)
                    .next_back()
                    .is_some_and(|&p| Some(p) > previous)
            {
                live |= run.live;
            }
            previous = Some(run.through);
        }
        masks.push(live);
    }
    Ok(masks)
}

fn transfer_pc(op: &JitInstruction) -> Option<u32> {
    Some(match op {
        JitInstruction::Direct(site) => site.pc as u32,
        JitInstruction::Dispatch(group) => group.call.pc,
        JitInstruction::Call(site) => site.pc,
        JitInstruction::Inline(site) => site.pc,
        JitInstruction::Allocate(plan) => plan.site.pc,
        JitInstruction::Construct(site) => site.pc,
        JitInstruction::Effect { pc, .. } => *pc,
        JitInstruction::Field { pc, .. }
        | JitInstruction::Array { pc, .. }
        | JitInstruction::Enum { pc, .. }
        | JitInstruction::Equal { pc, .. }
        | JitInstruction::Literal { pc, .. }
        | JitInstruction::StaticRoot { pc, .. }
        | JitInstruction::Primitive { pc, .. }
        | JitInstruction::ArrayRepeat { pc, .. }
        | JitInstruction::Concat { pc, .. }
        | JitInstruction::Numeric { pc, .. } => *pc as u32,
        JitInstruction::StageRoot { .. }
        | JitInstruction::BindArrayLength { .. }
        | JitInstruction::Copy { .. }
        | JitInstruction::CopyRoot { .. }
        | JitInstruction::ClearRoot { .. }
        | JitInstruction::Constant { .. }
        | JitInstruction::Hash { .. } => return None,
    })
}
