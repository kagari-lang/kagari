//! Diagnostic verifier. Join uses occur at predecessor exits, including
//! the implicit ABI predecessor. A selection only defines its hit edge.
mod origins;

use super::{
    Budget, check_cancel,
    flow::Dominance,
    invalid, origin,
    values::{Bank, Values},
};
use crate::diagnostic::BackendCompileError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotType, ValueType, builtin_representation},
    },
    declarations::native::is_buffer_declaration,
    heap::ArrayKind,
    jit::{
        BlockParams, CallArgs, DirectCall, EnumOp, Home, InstalledOp, JitBody,
        JitInstruction as Op, JitSlot, JitTrap, JumpKind, ScalarCondition,
        ScalarTerminator as Term,
    },
    layout::{logical::Kind, transport::GroupLayout},
};
use kagari_types::ty::TyKind;
use std::result;

type Result<T> = result::Result<T, BackendCompileError>;

#[derive(Debug, PartialEq, Eq)]
enum Ty<'a> {
    Scalar(ValueType),
    Root(&'a SlotType),
}

fn ty(body: &JitBody, id: u32) -> Result<Ty<'_>> {
    body.value_type(id)
        .map(Ty::Scalar)
        .or_else(|| body.root_type(id).map(Ty::Root))
        .ok_or_else(|| invalid(format!("SSA definition {id} has no typed home")))
}

fn bank(body: &JitBody, id: u32, kind: Bank) -> Result<()> {
    let scalar = matches!(ty(body, id)?, Ty::Scalar(_));
    if scalar != (kind == Bank::Scalar)
        || (kind == Bank::Root && matches!(body.ssa.homes[id as usize], Home::RootWindow(_)))
    {
        return Err(invalid(format!("invalid SSA {kind:?} use of {id}")));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Definition {
    Parameter,
    Local {
        block: usize,
        position: usize,
        hit: Option<usize>,
    },
}

struct Definitions<'a> {
    values: Vec<Option<Definition>>,
    dominance: &'a Dominance,
}

impl Definitions<'_> {
    fn define(&mut self, id: u32, at: Definition) -> Result<()> {
        if self
            .values
            .get_mut(id as usize)
            .ok_or_else(|| invalid("unknown SSA destination"))?
            .replace(at)
            .is_some()
        {
            return Err(invalid(format!("duplicate SSA definition {id}")));
        }
        Ok(())
    }

    fn require(&self, id: u32, block: usize, position: usize, edge: Option<usize>) -> Result<()> {
        let valid = match self.values.get(id as usize).copied().flatten() {
            Some(Definition::Parameter) => true,
            Some(Definition::Local {
                block: owner,
                position: at,
                hit,
            }) if block != BlockParams::ENTRY as usize => {
                if let Some(target) = hit {
                    (block == owner && edge == Some(target))
                        || (self.dominance.predecessors[target] == [owner as u32]
                            && self.dominance.dominates(target, block))
                } else if owner == block {
                    at < position
                } else {
                    self.dominance.dominates(owner, block)
                }
            }
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(invalid(format!(
                "SSA value {id} does not dominate use at {block}:{position}"
            )))
        }
    }
}

/// Check installed bindings once, before deriving effects or bounds even in
/// release builds. Edits must preserve the original binding and mapped lanes.
pub(super) fn projection(body: &JitBody, cancel: &CancellationToken) -> Result<()> {
    let local = || invalid("native projection contains compilation-local state");
    if body.ssa.working != Default::default() {
        return Err(local());
    }
    for block in &body.blocks {
        check_cancel(cancel)?;
        for op in &block.instructions {
            match op {
                Op::FrameFits { .. } | Op::Probe { .. } | Op::ReleaseWindow => return Err(local()),
                Op::Primitive {
                    kind, args, result, ..
                } => {
                    installed(body, kind, *args, *result)?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn installed(body: &JitBody, kind: &InstalledOp, args: CallArgs, result: JitSlot) -> Result<()> {
    let (element, layout) = match kind {
        InstalledOp::ReadProduct { element, layout }
        | InstalledOp::WriteProduct { element, layout } => (element, layout),
        InstalledOp::Read(ArrayKind::Product) | InstalledOp::Write(ArrayKind::Product) => {
            return Err(invalid("missing installed Product Buffer recipe"));
        }
        _ => return Ok(()),
    };
    let window = || invalid("invalid installed Product Buffer window");
    let first = args.scalars.first as usize;
    let count = usize::from(args.scalars.count);
    let root = usize::from(args.ref_base).checked_sub(body.refs.len());
    let scalars = usize::from(args.scalars.base).checked_sub(body.slots.len());
    // Only deferred receivers are bound to the SSA operand checked by origins.
    if !args.deferred
        || args.roots != 1
        || root.is_none_or(|offset| offset >= body.outgoing_refs)
        || scalars.is_none_or(|offset| offset + count > body.outgoing_scalars)
    {
        return Err(window());
    }
    let operands = body
        .ssa
        .operands
        .get(first..)
        .and_then(|inputs| inputs.get(..count + 1))
        .ok_or_else(window)?;
    let [index, suffix @ .., receiver] = operands else {
        return Err(window());
    };
    if body.value_type(*index) != Some(ValueType::U64)
        || !matches!(body.ssa.homes.get(*receiver as usize), Some(Home::Root(_)))
    {
        return Err(window());
    }
    let owner = || invalid("invalid installed Product Buffer application");
    let Some(SlotType::Value(ty)) = body.root_type(*receiver) else {
        return Err(owner());
    };
    let TyKind::NativeObject(buffer) = ty.kind() else {
        return Err(owner());
    };
    if !is_buffer_declaration(&buffer.declaration)
        || !buffer.associated_types.is_empty()
        || buffer.single_argument() != Some(element)
    {
        return Err(owner());
    }
    let ids = match (kind, &result) {
        (InstalledOp::ReadProduct { .. }, JitSlot::Group(ids, None))
            if !EXECUTION_CANCELLATION && suffix.is_empty() =>
        {
            ids.as_slice()
        }
        (InstalledOp::WriteProduct { .. }, JitSlot::Empty) => suffix,
        _ => return Err(window()),
    };
    let components = || invalid("invalid installed Product Buffer components");
    let values = &body.ssa.applications.as_ref().ok_or_else(owner)?.values;
    let Ok(GroupLayout::Product(_)) = values.transport(element, true, ids.len()) else {
        return Err(components());
    };
    // Transport bounds the child chain, but flattens padding boundaries.
    // Only a sole Product child shares its parent's storage recipe.
    let mut logical = &values.get(element).ok_or_else(components)?.cases[0].fields;
    while let [child] = logical.as_ref()
        && child.kind == Kind::Product
    {
        logical = &values.get(&child.ty).ok_or_else(components)?.cases[0].fields;
    }
    let fields = layout.scalar_fields().ok_or_else(components)?;
    if fields.len() != ids.len()
        || logical.len() != ids.len()
        || fields
            .zip(logical)
            .zip(ids)
            .any(|(((_, kind), field), &id)| {
                !matches!(field.kind, Kind::Scalar(ty)
                if kind == ArrayKind::for_element(&field.ty)
                    && body.value_type(id) == Some(builtin_representation(ty)))
            })
    {
        return Err(components());
    }
    Ok(())
}

fn declarations(body: &JitBody, cancel: &CancellationToken) -> Result<()> {
    if let Some(layouts) = &body.ssa.applications {
        for entry in &layouts.groups {
            check_cancel(cancel)?;
            let logical = body
                .refs
                .get(usize::from(entry.logical))
                .ok_or_else(|| invalid("undeclared aggregate root"))?;
            let first = usize::from(entry.first);
            let types = entry.layout.types().map(builtin_representation);
            if layouts
                .values
                .transport(logical.semantic_type(), true, types.width())
                != Ok(entry.layout)
                || body.slots.get(first..first + types.width()) != Some(types.as_slice())
            {
                return Err(invalid("SSA aggregate component types"));
            }
        }
    }
    Ok(())
}

fn signature(
    body: &JitBody,
    call: &DirectCall,
    input: &[Option<JitBody>],
    budget: &mut Budget,
) -> Result<()> {
    // Missing tier siblings remain callable by their verified Runtime slot.
    let Some(child) = input
        .get(call.target)
        .ok_or_else(|| invalid("unknown SSA direct call target"))?
    else {
        return Ok(());
    };
    let args = call.args;
    let prefix = call
        .captures
        .map_or([0, 0], |c| [usize::from(c.scalars), usize::from(c.refs)]);
    if child.param_count != prefix[0] + usize::from(args.scalars.count)
        || child.ref_count != prefix[1] + usize::from(args.roots)
    {
        return Err(invalid(format!(
            "SSA call {} argument arity for target {}",
            call.pc, call.target
        )));
    }
    let start = args.scalars.first as usize;
    for (index, &id) in body.ssa.operands[start..start + usize::from(args.scalars.count)]
        .iter()
        .enumerate()
    {
        if ty(body, id)? != ty(child, (index + prefix[0]) as u32)? {
            return Err(invalid("SSA call scalar argument type"));
        }
    }
    for (param, src) in call.forwarded_roots(body, child) {
        if ty(body, src)? != ty(child, param)? {
            return Err(invalid("SSA call root argument type"));
        }
    }
    if let JitSlot::Group(words, root) = call.result {
        let Some(group) = child.group_result else {
            return Err(invalid("missing SSA result group"));
        };
        if root.is_some() != group.root || group.words.width() != words.width() {
            return Err(invalid("SSA call result group arity"));
        }
        for (&id, &expected) in words.as_slice().iter().zip(group.words.as_slice()) {
            if ty(body, id)? != Ty::Scalar(expected) {
                return Err(invalid("SSA grouped result type"));
            }
        }
    }
    for block in &child.blocks {
        budget.spend(1, 0)?;
        if let Term::Return { value, .. } = block.terminator {
            match (call.result, value) {
                (JitSlot::Scalar(a), JitSlot::Scalar(b)) | (JitSlot::Root(a), JitSlot::Root(b))
                    if ty(body, a)? == ty(child, b)? => {}
                (JitSlot::Empty, JitSlot::Empty) | (JitSlot::Group(..), JitSlot::Group(..)) => {}
                _ => {
                    return Err(invalid(format!(
                        "SSA call {} result mismatch {:?} vs {:?}",
                        call.pc, call.result, value
                    )));
                }
            }
            break;
        }
    }
    Ok(())
}

fn terminal(term: &Term) -> Option<usize> {
    match *term {
        Term::Jump {
            kind: JumpKind::BackEdge(pc),
            ..
        }
        | Term::Return { pc, .. }
        | Term::Trap { pc }
        | Term::NativeFailure { pc, .. } => Some(pc),
        Term::ForLoop { pc, .. } => Some(pc as usize),
        Term::Select(ref t) => Some(t.site.1),
        _ => None,
    }
}

pub(super) fn verify(
    body: &JitBody,
    input: &[Option<JitBody>],
    index: usize,
    dominance: &Dominance,
    nodes: &[Vec<Values>],
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<()> {
    let source = input[index].as_ref().expect("projection owner");
    let mut definitions = Definitions {
        values: vec![None; body.ssa.homes.len()],
        dominance,
    };
    if body.param_count != source.param_count
        || body.ref_count != source.ref_count
        || body.param_count > body.slots.len()
        || body.ref_count > body.refs.len()
        || body.slots != source.slots
        || body.refs != source.refs
        || body.outgoing_refs != source.outgoing_refs
        || body.outgoing_scalars != source.outgoing_scalars
        || body.scalar_receiver != source.scalar_receiver
        || body.overflow != source.overflow
        || body.group_result != source.group_result
        || body.export_leaf != source.export_leaf
        || body.ssa.origin != source.ssa.origin
        || body.ssa.local_roots != source.ssa.local_roots
    {
        return Err(invalid(
            "SSA edit changed ingress, origin or original root map",
        ));
    }
    if body.ssa.applications != source.ssa.applications {
        return Err(invalid("SSA edit changed original component declarations"));
    }
    declarations(body, cancel)?;
    origins::verify(body, input, index, nodes, budget, cancel)?;
    for id in 0..body.param_count + body.ref_count {
        let expected = if id < body.param_count {
            Home::Scalar(id as u16)
        } else {
            Home::Root((id - body.param_count) as u16)
        };
        if body.ssa.homes.get(id) != Some(&expected)
            || ty(body, id as u32)? != ty(source, id as u32)?
        {
            return Err(invalid("invalid SSA ingress"));
        }
        definitions.define(id as u32, Definition::Parameter)?;
    }
    for (id, block) in body.blocks.iter().enumerate() {
        check_cancel(cancel)?;
        if block.staged_entry as usize > body.outgoing_refs {
            return Err(invalid("SSA staged entry outside outgoing root window"));
        }
        // A join row identifies a predecessor block. The projection
        // splits parallel select edges because only a hit defines dst.
        if let Term::Select(table) = &block.terminator
            && table.target == table.default
        {
            return Err(invalid("SSA select hit and miss share a predecessor"));
        }
        if let Some(join) = block
            .parameters
            .lookup(&body.ssa.joins)
            .ok_or_else(|| invalid("invalid SSA join handle"))?
        {
            if join.predecessors() != dominance.predecessors[id] {
                return Err(invalid("SSA join predecessor mismatch"));
            }
            for (dst, values) in join.columns() {
                if values.len() != join.predecessors().len() {
                    return Err(invalid("SSA join arity"));
                }
                definitions.define(
                    dst,
                    Definition::Local {
                        block: id,
                        position: 0,
                        hit: None,
                    },
                )?;
                for &arg in values {
                    if ty(body, dst)? != ty(body, arg)? {
                        return Err(invalid("SSA join type mismatch"));
                    }
                    // Local root joins reload the common published home.
                    // A window join uses its declaration for type only.
                    if let home @ (Home::Root(_) | Home::Local(_)) = body.ssa.homes[dst as usize]
                        && body.ssa.homes[arg as usize] != home
                    {
                        return Err(invalid("SSA local root join changed home"));
                    }
                }
            }
        }
        for (i, node) in nodes[id].iter().enumerate() {
            let hit = match &block.terminator {
                Term::Select(t) if i == block.instructions.len() => Some(t.target),
                _ => None,
            };
            for &(dst, kind) in &node.writes {
                bank(body, dst, kind)?;
                definitions.define(
                    dst,
                    Definition::Local {
                        block: id,
                        position: i + 1,
                        hit,
                    },
                )?;
            }
        }
    }
    for (id, block) in body.blocks.iter().enumerate() {
        check_cancel(cancel)?;
        if let Some(join) = block.parameters.get(&body.ssa.joins) {
            for (_, values) in join.columns() {
                for (&pred, &arg) in join.predecessors().iter().zip(values) {
                    definitions.require(arg, pred as usize, usize::MAX, Some(id))?;
                }
            }
        }
        for (i, node) in nodes[id].iter().enumerate() {
            for &(src, kind) in &node.reads {
                bank(body, src, kind)?;
                definitions.require(src, id, i + 1, None)?;
            }
        }
        for pc in block
            .instructions
            .iter()
            .filter_map(origin)
            .chain(terminal(&block.terminator))
        {
            if pc >= JitTrap::PC_LIMIT && body.ssa.working.scope(pc).is_none() {
                return Err(invalid(format!("invalid SSA word origin {pc}")));
            }
        }
        if let Term::Branch { condition, .. } = &block.terminator {
            let kind = match condition {
                ScalarCondition::Truthy(_) => ValueType::Bool,
                ScalarCondition::EqualI32 { .. } | ScalarCondition::LessI32 { .. } => {
                    ValueType::I32
                }
            };
            for &(src, _) in &nodes[id].last().expect("terminator").reads {
                if ty(body, src)? != Ty::Scalar(kind) {
                    return Err(invalid("SSA branch type mismatch"));
                }
            }
        }
        for op in &block.instructions {
            match op {
                Op::Copy { src, dst } if ty(body, *src)? != ty(body, *dst)? => {
                    return Err(invalid("SSA copy type mismatch"));
                }
                Op::StageRoot { dst, .. }
                    if !((body.refs.len()..body.refs.len() + body.outgoing_refs)
                        .contains(&(*dst as usize))) =>
                {
                    return Err(invalid("SSA staged root outside window"));
                }
                Op::Enum { pc, operation, .. } => match *operation {
                    EnumOp::PairTag { receiver, .. }
                    | EnumOp::GroupRoot { receiver, .. }
                    | EnumOp::PairPayload { receiver, .. } => {
                        if body.value_type(receiver) != Some(ValueType::U64) {
                            return Err(invalid("invalid group tag type"));
                        }
                        if let EnumOp::PairPayload {
                            offset, payload, ..
                        } = *operation
                        {
                            if !matches!(
                                body.value_type(payload),
                                Some(ValueType::I32 | ValueType::I64 | ValueType::U64)
                            ) {
                                return Err(invalid("non-integer group payload"));
                            }
                            // Only original, recoverable components occupy a
                            // contiguous bank. Inlining maps their SSA names
                            // independently after checking the source layout.
                            if body.ssa.working.scope(*pc).is_none() {
                                let (Home::Scalar(tag), Home::Scalar(value)) = (
                                    body.ssa.homes[receiver as usize],
                                    body.ssa.homes[payload as usize],
                                ) else {
                                    return Err(invalid("missing group payload home"));
                                };
                                if !matches!(offset, 1 | 2)
                                    || tag.checked_add(offset) != Some(value)
                                {
                                    return Err(invalid("invalid group payload home"));
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Op::Direct(call) | Op::Probe { call, .. } => signature(body, call, input, budget)?,
                Op::Dispatch(group) => {
                    for arm in &group.arms {
                        // A private placement can normalize an empty
                        // window to the end of the caller's local bank.
                        let mut args = group.call.args;
                        if args.roots == 0 {
                            args.ref_base = arm.args.ref_base;
                        }
                        if args.scalars.count == 0 {
                            args.scalars.base = arm.args.scalars.base;
                        }
                        if arm.pc != group.call.pc as usize
                            || arm.result != group.call.result
                            || arm.args != args
                        {
                            return Err(invalid("inconsistent SSA dispatch arm"));
                        }
                        signature(body, arm, input, budget)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
