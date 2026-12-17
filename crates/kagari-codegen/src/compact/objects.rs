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
        ConstructorKind, DirectCall, FieldLayout, FieldShape, JitBody, JitInstruction, JitSlot,
        NativeEffect, ScalarTerminator, Transfer,
    },
    roots::{LocalRoots, Point},
};
use std::collections::{BTreeMap, BTreeSet};

/// Bind a unique local home to the fields initialized by a constructor.
/// A returned structure also names its complete factory expansion.
pub struct Replacement {
    pub producer: Option<usize>,
    pub home: u16,
    pub words: usize,
}

struct Candidate {
    replacement: Replacement,
    remaining: u32,
    consumed: bool,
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
    // A terminal expansion can consume a locally initialized tail exactly
    // as it consumes a returned one. Require a full accounting of its
    // accesses and a last-use handoff, independently of staging order.
    for op in body.blocks.iter().flat_map(|block| &block.instructions) {
        cancel.check()?;
        if let JitInstruction::Allocate(plan) = op
            && plan.site.kind == ConstructorKind::Struct
            && !plan.site.requires_host_check
            && let Some(home) = body.ssa.unique_root(body.ref_count, plan.site.dst)
        {
            let args = plan.site.args;
            let words = usize::from(args.roots) + usize::from(args.scalars.count);
            candidates.insert(
                plan.site.dst,
                Candidate {
                    replacement: Replacement {
                        producer: None,
                        home,
                        words,
                    },
                    remaining: roots.usage[home as usize].reads,
                    consumed: false,
                },
            );
        }
    }
    for (producer, call) in factories {
        cancel.check()?;
        if let JitSlot::Root(id) = call.result
            && let Some(home) = body.ssa.unique_root(body.ref_count, id)
            && let Some(count) = returned_fields(call, bodies, &summary)
        {
            candidates.insert(
                id,
                Candidate {
                    replacement: Replacement {
                        producer: Some(producer),
                        home,
                        words: count,
                    },
                    remaining: roots.usage[usize::from(home)].reads,
                    consumed: true,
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
                    if let Some(candidate) = candidates.get_mut(&id)
                        && field_parameter(bodies, site.target, slot)
                    {
                        if candidate.replacement.producer.is_none() {
                            let home = candidate.replacement.home as usize;
                            let live = roots
                                .map
                                .masks(Point::after(site.pc as u32))
                                .nth(home / 64)
                                .unwrap_or_default();
                            if live & (1 << (home % 64)) != 0 {
                                candidates.remove(&id);
                                continue;
                            }
                            candidate.consumed = true;
                        }
                        consume(&mut candidates, id);
                    }
                }
            } else if let Some(pc) = guards.transfer_pc(op) {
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
        if candidate.consumed
            && candidate.remaining == 0
            && exposed[home / 64] & (1 << (home % 64)) == 0
        {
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
        body.ssa.unique_root(body.ref_count, id)?;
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
