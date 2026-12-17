//! A fresh scalar struct passed directly to a call with a pure early exit.
//! Facts belong to one verified projection. The backend must select the
//! exact current bodies, preserve admission, polls and observation, and
//! restrict the predicate to a non-publishing private entry. No transfer,
//! write or reentry can intervene between testing and consuming the proof.
//! On a miss, restore the original factory before any consumer effects.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    jit::{
        Allocation, BlockParams, ConstructorKind, DirectCall, FieldShape, Home, JitBlock, JitBody,
        JitInstruction as Op, JitSlot, JumpKind, ScalarCondition, ScalarSnapshot,
        ScalarTerminator as End, Transfer,
    },
    layout::transport::ScalarGroup,
    numeric_exec::payload::operation::ScalarOperation,
    roots::Point,
};
use kagari_types::ty::TyKind;

/// The original commitment point and the physical scalar types in field order.
#[derive(Clone, Copy)]
pub struct Producer {
    pub allocation: Allocation,
    pub fields: ScalarGroup<ValueType>,
}

/// The predicate reads consumer parameters in `sources` order. Only the
/// parameter at `predicate_key` may receive the corresponding producer fields.
/// A predicate result equal to `on_true` enters `pass` with a real object.
/// The opposite edge returns Unit immediately.
pub struct Guard<'a> {
    pub predicate: &'a DirectCall,
    pub sources: Vec<usize>,
    pub predicate_key: usize,
    pub pass: usize,
    pub on_true: bool,
}

fn scalar(body: &JitBody, id: u32) -> Option<ValueType> {
    let Home::Scalar(home) = *body.ssa.homes.get(id as usize)? else {
        return None;
    };
    body.slots.get(usize::from(home)).copied()
}

fn structure(body: &JitBody, home: usize) -> bool {
    matches!(body.refs.get(home), Some(SlotType::Value(ty)) if matches!(ty.kind(), TyKind::Struct(_)))
}

fn field_types(body: &JitBody, args: ScalarSnapshot) -> Option<ScalarGroup<ValueType>> {
    let first = args.first as usize;
    let operands = body
        .ssa
        .operands
        .get(first..first.checked_add(usize::from(args.count))?)?;
    let ty = |id| {
        scalar(body, id).filter(|ty| {
            matches!(
                ty,
                ValueType::Unit
                    | ValueType::Bool
                    | ValueType::Char
                    | ValueType::I32
                    | ValueType::I64
                    | ValueType::U64
                    | ValueType::F32
                    | ValueType::F64
            )
        })
    };
    Some(match *operands {
        [a] => ScalarGroup::One([ty(a)?]),
        [a, b] => ScalarGroup::Two([ty(a)?, ty(b)?]),
        [a, b, c] => ScalarGroup::Three([ty(a)?, ty(b)?, ty(c)?]),
        _ => return None,
    })
}

// NativeEffect::Local alone permits checked arithmetic and terminal traps.
// Use only total operations on verified inputs. Floating division follows
// IEEE semantics, including infinities and NaNs.
fn pure(op: &Op) -> bool {
    match op {
        Op::Constant { .. } | Op::Copy { .. } => true,
        Op::Numeric { op, .. } => matches!(
            op,
            ScalarOperation::FloatAdd(_)
                | ScalarOperation::FloatSub(_)
                | ScalarOperation::FloatMul(_)
                | ScalarOperation::FloatDiv(_)
                | ScalarOperation::FloatNeg(_)
                | ScalarOperation::Compare { .. }
                | ScalarOperation::BoolNot
        ),
        Op::Field {
            layout,
            transfer,
            prior: None,
            ..
        } => {
            matches!(layout.shape, FieldShape::Struct { .. })
                && matches!(transfer, Transfer::ReadRoot(_) | Transfer::ReadScalar(_))
                && layout.word(*transfer).is_some()
        }
        _ => false,
    }
}

/// Recognize a single-block producer whose only observable operation
/// is the final linked allocation. Keep the original argument snapshot
/// and constructor PC for materialization and failure recovery.
pub fn producer(body: &JitBody, cancel: &CancellationToken) -> Result<Option<Producer>, Cancelled> {
    cancel.check()?;
    let [block] = body.blocks.as_slice() else {
        return Ok(None);
    };
    let Some((Op::Allocate(plan), prefix)) = block.instructions.split_last() else {
        return Ok(None);
    };
    let site = plan.site;
    if body.group_result.is_some()
        || body.scalar_receiver
        || block.parameters != BlockParams::default()
        || block.staged_entry != 0
        || site.kind != ConstructorKind::Struct
        || site.requires_host_check
        || site.args.roots != 0
        || !matches!(block.terminator, End::Return {value: JitSlot::Root(id), ..} if id == site.dst)
        || body
            .ssa
            .unique_root(body.ref_count, site.dst)
            .is_none_or(|home| !structure(body, usize::from(home)))
    {
        return Ok(None);
    }
    for op in prefix {
        cancel.check()?;
        if !pure(op) {
            return Ok(None);
        }
    }
    let fields = field_types(body, site.args.scalars);
    Ok(fields.map(|fields| Producer {
        allocation: **plan,
        fields,
    }))
}

/// Check two adjacent Direct instructions from the same block, in execution
/// order. The caller must supply the actual adjacent pair. The first result
/// dominates the second call. Its only use in this interval must be one
/// deferred move to that consumer. Both calls need their complete original
/// argument definitions for recovery.
///
/// The original local can die at an elided MoveToOutRef before the call.
/// Require it live after construction and dead after argument handoff.
/// This covers all continuations without treating a later definition in
/// the same physical home as an alias.
pub fn argument(body: &JitBody, factory: &DirectCall, call: &DirectCall) -> Option<usize> {
    let JitSlot::Root(id) = factory.result else {
        return None;
    };
    let Home::Root(home) = *body.ssa.homes.get(id as usize)? else {
        return None;
    };
    let home = usize::from(home);
    if factory.pc >= call.pc
        || factory.captures.is_some()
        || factory.scalar_receiver
        || (factory.args.roots != 0 && !factory.args.deferred)
        || call.captures.is_some()
        || call.scalar_receiver
        || !call.args.deferred
        || call.args.scalars.count != 0
        || call.result != JitSlot::Empty
        || !structure(body, home)
    {
        return None;
    }
    let roots = body.ssa.local_roots.as_ref()?;
    let live = |point| {
        roots
            .map
            .masks(point)
            .nth(home / 64)
            .map(|word| word & (1 << (home % 64)) != 0)
    };
    if !live(Point::after(factory.pc as u32))? || live(Point::suspended(call.pc as u32))? {
        return None;
    }
    let mut key = None;
    for (index, &source) in call
        .args
        .deferred_roots(&body.ssa.operands)
        .iter()
        .enumerate()
    {
        if source == id {
            if key.replace(index).is_some() {
                return None;
            }
        } else if body.ssa.homes.get(source as usize) == body.ssa.homes.get(id as usize) {
            return None;
        }
    }
    key
}

fn empty_exit(block: &JitBlock) -> bool {
    block.instructions.is_empty()
        && matches!(
            block.terminator,
            End::Return {
                value: JitSlot::Empty,
                ..
            }
        )
}

fn root_parameters(body: &JitBody) -> bool {
    body.param_count == 0 && !body.scalar_receiver && body.group_result.is_none()
}

/// Check the consumer of a proved argument. `key` indexes its reference
/// parameters and `fields` must come from the exact linked producer.
/// Only the first branch is bypassable. After materialization the entire
/// continuation, including every escaping use, keeps the same root.
pub fn consumer<'a>(
    body: &'a JitBody,
    bodies: &[Option<JitBody>],
    key: usize,
    fields: ScalarGroup<ValueType>,
    cancel: &CancellationToken,
) -> Result<Option<Guard<'a>>, Cancelled> {
    cancel.check()?;
    let Some(entry) = body.blocks.first() else {
        return Ok(None);
    };
    let [Op::Direct(predicate)] = entry.instructions.as_slice() else {
        return Ok(None);
    };
    let End::Branch {
        condition: ScalarCondition::Truthy(test),
        yes,
        no,
    } = entry.terminator
    else {
        return Ok(None);
    };
    if !root_parameters(body)
        || key >= body.ref_count
        || !structure(body, key)
        || entry.parameters != BlockParams::default()
        || entry.staged_entry != 0
        || predicate.result != JitSlot::Scalar(test)
        || scalar(body, test) != Some(ValueType::Bool)
        || predicate.captures.is_some()
        || predicate.scalar_receiver
        || !predicate.args.deferred
        || predicate.args.scalars.count != 0
        || yes == no
        || yes == 0
        || no == 0
        || body.blocks[yes].parameters != BlockParams::default()
        || body.blocks[no].parameters != BlockParams::default()
        || body.blocks[yes].staged_entry != 0
        || body.blocks[no].staged_entry != 0
    {
        return Ok(None);
    }
    let (pass, on_true) = match (empty_exit(&body.blocks[yes]), empty_exit(&body.blocks[no])) {
        (false, true) => (yes, true),
        (true, false) => (no, false),
        _ => return Ok(None),
    };
    let Some(Some(leaf)) = bodies.get(predicate.target) else {
        return Ok(None);
    };
    if !root_parameters(leaf) || usize::from(predicate.args.roots) != leaf.ref_count {
        return Ok(None);
    }
    let mut predicate_key = None;
    let mut sources = Vec::with_capacity(leaf.ref_count);
    for &id in predicate.args.deferred_roots(&body.ssa.operands) {
        cancel.check()?;
        let slot = id as usize;
        if slot >= body.ref_count
            || body.ssa.homes[slot] != Home::Root(slot as u16)
            || body.refs[slot] != leaf.refs[sources.len()]
        {
            return Ok(None);
        }
        if slot == key && predicate_key.replace(sources.len()).is_some() {
            return Ok(None);
        }
        sources.push(slot);
    }
    let Some(predicate_key) = predicate_key else {
        return Ok(None);
    };
    if !total_predicate(leaf, predicate_key, fields, cancel)? {
        return Ok(None);
    }
    Ok(Some(Guard {
        predicate,
        sources,
        predicate_key,
        pass,
        on_true,
    }))
}

// A read of a different formal may follow other objects. Only the
// scalarized formal loses its root, and every original read of that
// unchanged home must be a checked field access on the same definition.
fn total_predicate(
    body: &JitBody,
    key: usize,
    fields: ScalarGroup<ValueType>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let Some(facts) = &body.ssa.local_roots else {
        return Ok(false);
    };
    let usage = facts.usage[key];
    if usage.writes != 0 || usage.reads == 0 || body.ssa.homes[key] != Home::Root(key as u16) {
        return Ok(false);
    }
    let mut reads = 0;
    for block in &body.blocks {
        cancel.check()?;
        // Every cycle in verified Compact has a polling edge. The
        // predicate cannot restart, loop or take a terminal fault.
        match block.terminator {
            End::Jump {
                kind: JumpKind::Forward | JumpKind::Fallthrough,
                ..
            }
            | End::Branch { .. }
            | End::Switch { .. }
            | End::Select(_) => {}
            End::Return {
                value: JitSlot::Scalar(id),
                ..
            } if scalar(body, id) == Some(ValueType::Bool) => {}
            _ => return Ok(false),
        }
        for op in &block.instructions {
            cancel.check()?;
            if !pure(op) {
                return Ok(false);
            }
            if let Op::Field {
                receiver,
                layout,
                transfer,
                ..
            } = *op
                && receiver as usize == key
            {
                let Transfer::ReadScalar(dst) = transfer else {
                    return Ok(false);
                };
                if layout.refs != 0
                    || usize::from(layout.scalars) != fields.width()
                    || scalar(body, dst) != Some(fields.as_slice()[usize::from(layout.ordinal)])
                {
                    return Ok(false);
                }
                reads += 1;
            }
        }
    }
    Ok(reads == usage.reads)
}
