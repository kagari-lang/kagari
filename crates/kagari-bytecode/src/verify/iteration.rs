//! Bind private integer iteration at verified instruction ordinals.
//! Keep the original word PCs and CFG. A private range stores its evaluated
//! bounds. Each iterator owns a separate current value, last value and live
//! flag. The fourth scalar holds the delta for the next successful pull.

mod lifetimes;

#[cfg(test)]
mod tests;

use super::{
    flow::VerifiedFlow,
    operands::{Outgoing, Slot},
};
use crate::{
    program::{CompactFunction, contract::BodyRole},
    word::{AggregateMember, DecodedInstruction, MAX_BANK, Opcode, Operands, ResultSlot},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
use kagari_types::{
    language::binding::bounded_range,
    scalar::{BuiltinType, IntegerType},
    ty::TyKind,
};
use std::collections::{BTreeMap, HashMap};

/// One replacement in an installation-specific execution plan. All indices
/// denote scalar locals. The original Compact stream remains authoritative.
#[derive(Debug, Clone, Copy)]
pub enum Action {
    Bounds {
        first: u32,
        limit: u32,
        start: u32,
        end: u32,
    },
    Skip,
    Open {
        cursor: u32,
        first: u32,
        limit: u32,
        ty: BuiltinType,
        inclusive: bool,
    },
    Test {
        cursor: u32,
        dst: u32,
    },
    Yield {
        cursor: u32,
        dst: u32,
        ty: BuiltinType,
    },
}

/// Extra private locals precede the outgoing window. Both projections own
/// the same ordinals; grouped native parameters may shift scalar positions.
#[derive(Debug, Default, Clone)]
pub struct Iteration {
    locals: Vec<BuiltinType>,
    actions: BTreeMap<usize, Action>,
}

impl Iteration {
    pub fn locals(&self) -> &[BuiltinType] {
        &self.locals
    }

    pub fn action(&self, ordinal: usize) -> Option<Action> {
        self.actions.get(&ordinal).copied()
    }

    /// Each replaced definition of a typed range slot uses the same pair.
    /// The VM must still account for other lifetimes of that slot.
    pub(super) fn bound_homes(
        &self,
        code: &[DecodedInstruction],
        slots: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<u32>>, Cancelled> {
        let mut homes = vec![None; slots];
        for (&ordinal, action) in &self.actions {
            cancel.check()?;
            if let Action::Bounds { first, .. } = *action {
                let Operands::Construct { dst, .. } = code[ordinal].operands else {
                    unreachable!("bound struct constructor")
                };
                homes[dst as usize] = Some(first);
            }
        }
        Ok(homes)
    }
}

#[derive(Clone, Copy)]
enum Site {
    Bounds {
        range: usize,
        start: u32,
        end: u32,
    },
    Open {
        pull: FunctionRef,
        range: usize,
        iterator: usize,
        inclusive: bool,
        ty: BuiltinType,
    },
    Next {
        pull: FunctionRef,
        iterator: usize,
        test: u32,
        item: u32,
        ty: BuiltinType,
    },
}

fn range_type(slot: &SlotType) -> Option<(BuiltinType, bool)> {
    let SlotType::Value(ty) = slot else {
        return None;
    };
    let (item, inclusive) = bounded_range(ty)?;
    let TyKind::Builtin(ty) = item.kind() else {
        return None;
    };
    IntegerType::from_builtin(*ty)?;
    Some((*ty, inclusive))
}

// A clean entry and two adjacent moves let Bounds read both locals at
// construction. Only destinations must be distinct: x..=x shares a source.
fn bounds(body: &CompactFunction, flow: &VerifiedFlow, i: usize) -> Option<Site> {
    let ops = &flow.operands.operations;
    let consumer = &ops[i + 2];
    let Some(Slot::Root(dst)) = consumer.write else {
        return None;
    };
    let range = usize::from(dst);
    range_type(&body.refs[range])?;
    let Outgoing::Consume { id, .. } = consumer.outgoing else {
        return None;
    };
    let (window, _) = flow.operands.window(id);
    if window.counts != [0, 2] {
        return None;
    }
    let mut fields = [None; 2];
    for op in &ops[i..i + 2] {
        let Outgoing::Move(slot @ Slot::Scalar(_)) = op.outgoing else {
            return None;
        };
        let Some(Slot::Scalar(src)) = op.reads[0] else {
            return None;
        };
        fields[window.staged_index(slot)?] = Some(u32::from(src));
    }
    Some(Site::Bounds {
        range,
        start: fields[0]?,
        end: fields[1]?,
    })
}

struct DirectCall {
    receiver: usize,
    target: FunctionRef,
    result: u32,
}

// A stage consumes a local, then the call consumes precisely that one
// outgoing argument. The layout proof owns relative and absolute indices.
fn direct_call(
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    index: usize,
) -> Option<DirectCall> {
    let [stage, call, ..] = code else { return None };
    if stage.opcode != Opcode::MoveToOutRef || call.opcode != Opcode::CallDirect {
        return None;
    }
    let Operands::CallDirect {
        target,
        ref_base,
        result: ResultSlot::Ref(result),
        ..
    } = call.operands
    else {
        return None;
    };
    let stage = &flow.operands.operations[index];
    let [Some(Slot::Root(receiver)), None, None] = stage.reads else {
        return None;
    };
    let Outgoing::Move(argument @ Slot::Root(_)) = stage.outgoing else {
        return None;
    };
    let consumer = &flow.operands.operations[index + 1];
    let Outgoing::Consume { ancestor: 0, id } = consumer.outgoing else {
        return None;
    };
    let (window, arguments) = flow.operands.window(id);
    if window.counts != [1, 0]
        || u32::from(window.bases[0]) != ref_base
        || !arguments.eq([argument])
        || !matches!(consumer.write, Some(Slot::Root(dst)) if u32::from(dst) == result)
    {
        return None;
    }
    Some(DirectCall {
        receiver: usize::from(receiver),
        target: FunctionRef::new(target as usize),
        result,
    })
}

// All predecessors of the payload must pass through the successful test.
// An extra entry could observe a stale item or repeat the step.
fn next(
    body: &CompactFunction,
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    block: usize,
    incoming: &[usize],
    call: DirectCall,
) -> Option<Site> {
    let range = flow.operations(block);
    let [yes, _] = *flow.successors(block) else {
        return None;
    };
    if incoming[yes as usize] != 1 || flow.operations(yes as usize).start != range.end {
        return None;
    }
    let [test, branch, payload, ..] = code else {
        return None;
    };
    if test.opcode != Opcode::TestEnumVariant {
        return None;
    }
    let Operands::AggregateRead {
        receiver: tested,
        dst,
        member: AggregateMember::Variant(0),
        ..
    } = test.operands
    else {
        return None;
    };
    let Operands::AggregateRead {
        receiver: read,
        dst: item,
        member: AggregateMember::Payload {
            variant: 0,
            field: 0,
        },
        ..
    } = payload.operands
    else {
        return None;
    };
    if tested != call.result
        || read != call.result
        || !matches!(branch.opcode, Opcode::JumpIfFalse | Opcode::JumpIfFalseLong)
        || !matches!(branch.operands, Operands::Branch { condition, .. } if condition == dst)
        || payload.opcode != Opcode::GetEnumPayloadScalar
    {
        return None;
    }
    let TyKind::Builtin(ty) = body.scalars[item as usize].semantic_type().kind() else {
        return None;
    };
    IntegerType::from_builtin(*ty)?;
    Some(Site::Next {
        iterator: call.receiver,
        pull: call.target,
        test: dst,
        item,
        ty: *ty,
    })
}

fn open(body: &CompactFunction, call: DirectCall, pull: FunctionRef) -> Option<Site> {
    let (ty, inclusive) = range_type(&body.refs[call.receiver])?;
    Some(Site::Open {
        range: call.receiver,
        iterator: call.result as usize,
        pull,
        inclusive,
        ty,
    })
}

fn recognize(
    body: &CompactFunction,
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    targets: &HashMap<FunctionRef, FunctionRef>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Site>, Cancelled> {
    let incoming = flow.incoming(cancel)?;
    let mut sites = BTreeMap::new();
    for block in 0..flow.len() {
        cancel.check()?;
        let range = flow.operations(block);
        let mut staged = !flow.clean_entry(block);
        for i in range.clone() {
            cancel.check()?;
            let slot = match flow.operands.operations[i].outgoing {
                Outgoing::Consume { .. } => {
                    staged = false;
                    continue;
                }
                Outgoing::Move(slot) if !staged => slot,
                _ => continue,
            };
            staged = true;
            let site = match slot {
                Slot::Scalar(_)
                    if range.end - i >= 3 && code[i + 2].opcode == Opcode::MakeStruct =>
                {
                    bounds(body, flow, i)
                }
                Slot::Root(_) => {
                    let Some(call) = direct_call(flow, &code[i..range.end], i) else {
                        continue;
                    };
                    if let Some(&pull) = targets.get(&call.target) {
                        open(body, call, pull)
                    } else if range.end - i == 4 {
                        // The connected opening must prove this exact pull.
                        next(body, flow, &code[i + 2..], block, &incoming, call)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(site) = site {
                sites.insert(i, site);
            }
        }
    }
    Ok(sites)
}

impl Site {
    fn offsets(&self) -> &'static [usize] {
        match self {
            Self::Bounds { .. } => &[0, 1, 2],
            Self::Open { .. } => &[0, 1],
            Self::Next { .. } => &[0, 1, 2, 4],
        }
    }
}

// Lifetime analysis connects definitions, including across joins. Every
// pull in the component must name the method certified for every opener.
fn complete(
    ordinals: &[usize],
    sites: &BTreeMap<usize, Site>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let mut bounds = false;
    let mut opened = None;
    let mut called = None;
    for ordinal in ordinals {
        cancel.check()?;
        let (slot, target) = match sites[ordinal] {
            Site::Bounds { .. } => {
                bounds = true;
                continue;
            }
            Site::Open { pull, .. } => (&mut opened, pull),
            Site::Next { pull, .. } => (&mut called, pull),
        };
        if *slot.get_or_insert(target) != target {
            return Ok(false);
        }
    }
    Ok(bounds && opened.is_some() && opened == called)
}

// Every private component has closed definitions. Reuse scalar storage
// when a later definition reuses the same typed reference slot. Commit
// whole components only, leaving independent loops eligible on exhaustion.
fn assign(
    body: &CompactFunction,
    flow: &VerifiedFlow,
    sites: &BTreeMap<usize, Site>,
    cancel: &CancellationToken,
) -> Result<Iteration, Cancelled> {
    let mut plan = Iteration::default();
    let capacity = MAX_BANK - body.scalars.len() - usize::from(body.max_out_scalars);
    let mut watched = vec![false; body.refs.len()];
    for watch in &body.debug.locals {
        cancel.check()?;
        if watch.bank == SlotBank::Ref {
            watched[watch.slot as usize] = true;
        }
    }
    let groups = lifetimes::groups(flow, sites, &watched, cancel)?;
    let mut bases = vec![None; body.refs.len()];
    let mut reserved = Vec::new();
    for ordinals in groups.into_values() {
        cancel.check()?;
        if !complete(&ordinals, sites, cancel)? {
            continue;
        }
        let before = plan.locals.len();
        reserved.clear();
        let mut reserve = |id: usize, types: &[BuiltinType]| {
            if bases[id].is_none() {
                reserved.push(id);
                bases[id] = Some((body.scalars.len() + plan.locals.len()) as u32);
                plan.locals.extend_from_slice(types);
            }
        };
        for &ordinal in &ordinals {
            cancel.check()?;
            if let Site::Open {
                range,
                iterator,
                ty,
                ..
            } = sites[&ordinal]
            {
                reserve(range, &[ty, ty]);
                reserve(iterator, &[ty, ty, BuiltinType::Bool, ty]);
            }
        }
        if plan.locals.len() > capacity {
            plan.locals.truncate(before);
            for &id in &reserved {
                cancel.check()?;
                bases[id] = None;
            }
            continue;
        }
        for i in ordinals {
            cancel.check()?;
            plan.replace(i, sites[&i], &bases);
        }
    }
    Ok(plan)
}

impl Iteration {
    fn replace(&mut self, i: usize, site: Site, bases: &[Option<u32>]) {
        match site {
            Site::Bounds { range, start, end } => {
                let first = bases[range].expect("private range");
                self.actions.insert(i, Action::Skip);
                self.actions.insert(i + 1, Action::Skip);
                self.actions.insert(
                    i + 2,
                    Action::Bounds {
                        first,
                        limit: first + 1,
                        start,
                        end,
                    },
                );
            }
            Site::Open {
                range,
                iterator,
                ty,
                inclusive,
                ..
            } => {
                let first = bases[range].expect("private range");
                let cursor = bases[iterator].expect("private iterator");
                self.actions.insert(i, Action::Skip);
                self.actions.insert(
                    i + 1,
                    Action::Open {
                        cursor,
                        first,
                        limit: first + 1,
                        ty,
                        inclusive,
                    },
                );
            }
            Site::Next {
                iterator,
                test,
                item,
                ty,
                ..
            } => {
                let cursor = bases[iterator].expect("private iterator");
                self.actions.insert(i, Action::Skip);
                self.actions.insert(i + 1, Action::Skip);
                self.actions
                    .insert(i + 2, Action::Test { cursor, dst: test });
                self.actions.insert(
                    i + 4,
                    Action::Yield {
                        cursor,
                        dst: item,
                        ty,
                    },
                );
            }
        }
    }
}

pub(super) fn bind(
    body: &CompactFunction,
    flow: &mut VerifiedFlow,
    code: &[DecodedInstruction],
    targets: &HashMap<FunctionRef, FunctionRef>,
    cancel: &CancellationToken,
) -> Result<Option<Iteration>, Cancelled> {
    if body.role == BodyRole::Resume || !body.refs.iter().any(|slot| range_type(slot).is_some()) {
        return Ok(None);
    }
    let sites = recognize(body, flow, code, targets, cancel)?;
    if !sites.values().any(|site| matches!(site, Site::Next { .. })) {
        return Ok(None);
    }
    let plan = assign(body, flow, &sites, cancel)?;
    if plan.locals.is_empty() {
        return Ok(None);
    }
    // None of these sites can observe or define a managed slot any more.
    // Root maps must never mark a stale previous value as a live iterator.
    for &ordinal in plan.actions.keys() {
        cancel.check()?;
        let op = &mut flow.operands.operations[ordinal];
        op.reads = [None; 3];
        op.write = None;
        op.outgoing = Outgoing::Unchanged;
    }
    flow.operands
        .shift_scalars(plan.locals.len() as u16, cancel)?;
    Ok(Some(plan))
}

impl Iteration {
    /// Keep the private loop's locals and original endpoint operands in
    /// the same physical frame as the expanded incoming scalar prefix.
    pub(super) fn insert_params(
        &mut self,
        from: u32,
        extra: u32,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let shift = |slot: &mut u32| {
            if *slot >= from {
                *slot += extra
            }
        };
        for action in self.actions.values_mut() {
            cancel.check()?;
            match action {
                Action::Bounds {
                    first,
                    limit,
                    start,
                    end,
                } => {
                    shift(first);
                    shift(limit);
                    shift(start);
                    shift(end);
                }
                Action::Open {
                    cursor,
                    first,
                    limit,
                    ..
                } => {
                    shift(cursor);
                    shift(first);
                    shift(limit);
                }
                Action::Test { cursor, dst } | Action::Yield { cursor, dst, .. } => {
                    shift(cursor);
                    shift(dst);
                }
                Action::Skip => {}
            }
        }
        Ok(())
    }
}
