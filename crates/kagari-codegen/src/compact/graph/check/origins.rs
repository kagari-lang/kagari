//! Compare edited effects to the immutable projection. An operation owns
//! both its recovery site and its typed inputs, even for a sparse callee.
use super::{Op, Result, Term, Ty, Values, declarations, invalid, terminal, ty};
use crate::compact::graph::{
    Budget, Poll, check_cancel, escape,
    inline::{prefix, splice::relocate},
    origin,
    values::snapshot,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallTarget, Constructor, ConstructorKind, FieldShape, Home, InstalledOp, JitBody, JitCapacity,
    JitSlot, ProductTransfer, Transfer,
    rename::{self, Rename},
    working::{InlineScope, WorkingSet},
};
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    layout::logical::Kind,
};
use std::{
    collections::{BTreeMap, HashSet},
    ptr,
};

/// Strip only definition names. Keep binding, offsets, immediates, checked
/// layout, numeric policy and argument windows in the operation identity.
struct Erase;

impl Rename for Erase {
    fn read(&mut self, id: &mut u32) {
        *id = 0;
    }

    fn write(&mut self, id: &mut u32) {
        *id = 0;
    }

    fn root(&mut self, id: &mut u32) {
        *id = 0;
    }

    fn write_root(&mut self, id: &mut u32) {
        *id = 0;
    }

    fn selected(&mut self, id: &mut u32) {
        *id = 0;
    }

    fn forwarded(&mut self, id: &mut u32) {
        *id = 0;
    }
}

fn identity(op: &Op) -> Op {
    let mut shape = op.clone();
    rename::instruction(&mut shape, &mut Erase);
    shape
}

fn same_types(
    body: &JitBody,
    actual: &Values,
    source: &JitBody,
    expected: &Values,
) -> Result<bool> {
    for (values, originals) in [
        (&actual.reads, &expected.reads),
        (&actual.writes, &expected.writes),
    ] {
        if values.len() != originals.len() {
            return Ok(false);
        }
        for (&(a, bank), &(b, kind)) in values.iter().zip(originals) {
            if bank != kind || ty(body, a)? != ty(source, b)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Scalar replacement preserves the original fixed array, index, direction,
/// layout and fault PC. Only the managed value changes representation.
fn scalarized_product(
    body: &JitBody,
    op: &Op,
    source: &JitBody,
    original: &Op,
    budget: &mut Budget,
) -> Result<bool> {
    let (
        Op::ProductArray {
            pc,
            receiver,
            index,
            layout,
            transfer,
        },
        Op::ProductArray {
            pc: old_pc,
            receiver: old_receiver,
            index: old_index,
            layout: old_layout,
            transfer: old,
        },
    ) = (op, original)
    else {
        return Ok(false);
    };
    if (pc, receiver, index) != (old_pc, old_receiver, old_index)
        || !ptr::eq(layout.as_ref(), old_layout.as_ref())
        || ty(body, *receiver)? != ty(source, *old_receiver)?
        || ty(body, *index)? != ty(source, *old_index)?
    {
        return Ok(false);
    }
    let (root, ids) = match (old, transfer) {
        (ProductTransfer::ReadRoot(root), ProductTransfer::Read(ids))
        | (ProductTransfer::WriteRoot(root), ProductTransfer::Write(ids)) => (*root, ids),
        _ => return Ok(false),
    };
    let Some(value) = source.root_type(root).and_then(|slot| {
        source
            .ssa
            .applications
            .as_ref()?
            .values
            .get(slot.semantic_type())
    }) else {
        return Ok(false);
    };
    budget.spend(ids.len(), 0)?;
    Ok(value.kind == Kind::Product && layout.words() == ids.len() && value.cases[0].fields.len() == ids.len()
        && value.cases[0].fields.iter().zip(ids).all(|(field,&id)| matches!(field.kind, Kind::Scalar(ty) if body.value_type(id) == Some(builtin_representation(ty)))))
}

fn same_site(actual: &Term, expected: &Term) -> bool {
    match (actual, expected) {
        (
            Term::ForLoop {
                predicate: a,
                step: x,
                ..
            },
            Term::ForLoop {
                predicate: b,
                step: y,
                ..
            },
        ) => a == b && x == y,
        (Term::Select(a), Term::Select(b)) => {
            a.site.0 == b.site.0
                && WorkingSet::word(a.site.1) == b.site.1
                && a.low == b.low
                && a.values == b.values
        }
        (Term::NativeFailure { trap_pc: a, .. }, Term::NativeFailure { trap_pc: b, .. }) => a == b,
        (Term::Return { value: a, .. }, Term::Return { value: b, .. }) => matches!(
            (a, b),
            (JitSlot::Empty, JitSlot::Empty)
                | (JitSlot::Scalar(_), JitSlot::Scalar(_))
                | (JitSlot::Root(_), JitSlot::Root(_))
                | (JitSlot::Group(..), JitSlot::Group(..))
        ),
        (Term::Jump { .. }, Term::Jump { .. }) | (Term::Trap { .. }, Term::Trap { .. }) => true,
        _ => false,
    }
}

/// Removing every polling edge must leave a DAG. A fused loop checks
/// only its taken arm, even when the exit has the same destination.
fn cycles(body: &JitBody, cancel: &CancellationToken) -> Result<()> {
    let edges = |id: usize| {
        let term = &body.blocks[id].terminator;
        term.successors().skip(usize::from(term.is_latch()))
    };
    let mut incoming = vec![0usize; body.blocks.len()];
    for id in 0..body.blocks.len() {
        for to in edges(id) {
            incoming[to] += 1;
        }
    }
    let mut ready: Vec<_> = incoming
        .iter()
        .enumerate()
        .filter_map(|(id, &n)| (n == 0).then_some(id))
        .collect();
    let mut remaining = body.blocks.len();
    while let Some(id) = ready.pop() {
        check_cancel(cancel)?;
        remaining -= 1;
        for to in edges(id) {
            incoming[to] -= 1;
            if incoming[to] == 0 {
                ready.push(to);
            }
        }
    }
    if remaining != 0 {
        return Err(invalid("SSA cycle bypasses a cancellation poll"));
    }
    Ok(())
}

/// A child declaration still names its component lanes after the caller
/// stops using the child's physical banks. Explicit scalar inputs can
/// alias, but each new definition and each logical root has a private home.
fn instance(
    body: &JitBody,
    child: &JitBody,
    scope: InlineScope,
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<()> {
    let Some(layouts) = &child.ssa.applications else {
        return Ok(());
    };
    budget.spend(child.ssa.homes.len() + layouts.groups.len(), 0)?;
    declarations(child, cancel)?;
    let first = usize::from(scope.roots);
    if body.ssa.working.roots.get(first..first + child.refs.len()) != Some(&child.refs)
        || child.param_count
            != usize::from(scope.arguments.count)
                + scope.inputs.map_or(0, |i| usize::from(i.scalars))
    {
        return Err(invalid("SSA inline component declarations"));
    }
    for (id, &home) in child.ssa.homes.iter().enumerate() {
        let actual = scope
            .definition(id as u32, &body.ssa.operands)
            .ok_or_else(|| invalid("missing SSA inline definition"))?;
        let mapped = body.ssa.homes.get(actual as usize);
        let same_home = match home {
            Home::Scalar(_) => id < child.param_count || matches!(mapped, Some(Home::Value(_))),
            Home::Root(r) => {
                matches!(mapped, Some(Home::Local(slot)) if Some(*slot) == scope.roots.checked_add(r))
            }
            _ => false,
        };
        if !same_home || ty(body, actual)? != ty(child, id as u32)? {
            return Err(invalid("SSA inline component type or lane"));
        }
    }
    Ok(())
}

/// A borrowed field address cannot carry a header, a root, or a different
/// application with the same word count. Check its immutable factory and
/// the relocation of the exact constructor operands, including constants.
fn view(
    body: &JitBody,
    root: u32,
    site: Constructor,
    origins: &[(&JitBody, &Op)],
    budget: &mut Budget,
) -> Result<()> {
    let scope = body
        .ssa
        .working
        .scope(site.pc as usize)
        .ok_or_else(|| invalid("missing private field origin"))?;
    if site.requires_host_check
        || !matches!(site.kind, ConstructorKind::Struct | ConstructorKind::Tuple)
    {
        return Err(invalid("invalid private field layout"));
    }
    for &(source, op) in origins {
        let Some(original) = escape::constructor(op) else {
            continue;
        };
        let from = original.args.scalars;
        let to = site.args.scalars;
        if original.kind != site.kind
            || original.args.roots != 0
            || from.first.checked_add(scope.operands) != Some(to.first)
            || from.count != to.count
            || ty(source, original.dst)? != ty(body, root)?
        {
            continue;
        }
        let n = usize::from(from.count);
        budget.spend(n, 0)?;
        let operands = &body.ssa.operands;
        let before = &source.ssa.operands[from.first as usize..from.first as usize + n];
        let after = &operands[to.first as usize..to.first as usize + n];
        if before
            .iter()
            .map(|&id| scope.definition(id, operands))
            .eq(after.iter().copied().map(Some))
        {
            return Ok(());
        }
    }
    Err(invalid("private argument does not match its factory"))
}

pub(super) fn verify(
    body: &JitBody,
    input: &[Option<JitBody>],
    index: usize,
    nodes: &[Vec<Values>],
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<()> {
    let source = input[index].as_ref().expect("present owner");
    cycles(body, cancel)?;
    if ptr::eq(body, source) {
        return Ok(());
    }
    let mut ops = BTreeMap::<usize, Vec<(&JitBody, &Op)>>::new();
    let mut exits = BTreeMap::new();
    let mut polls = Vec::new();
    let mut casts = HashSet::new();
    let work = &body.ssa.working;
    let mut entries = BTreeMap::new();
    let mut fragments = BTreeMap::new();
    for fragment in &work.fragments {
        if fragments.insert(fragment.call, fragment).is_some()
            || fragment.blocks.first() != Some(&0)
            || !fragment.blocks.is_sorted()
            || !body.blocks.get(fragment.residual).is_some_and(|b| {
                b.instructions
                    .iter()
                    .any(|op| matches!(op,Op::Direct(site) if site.pc==fragment.call))
            })
            || !body.blocks.get(fragment.success).is_some_and(|b| {
                b.instructions
                    .iter()
                    .any(|op| matches!(op,Op::Poll{pc} if *pc==fragment.call))
            })
        {
            return Err(invalid("invalid SSA partial call exits"));
        }
        // The original call and the bypass own disjoint polls.
        polls.push(Poll::Call(fragment.call));
        // A sunk producer keeps its own poll on the successful path
        // and its ordinary physical call on the other one.
        for op in &body.blocks[fragment.success].instructions {
            if let Op::Poll { pc } = *op
                && pc != fragment.call
                && work.scope(pc).is_none()
                && body.blocks[fragment.residual]
                    .instructions
                    .iter()
                    .any(|op| matches!(op,Op::Direct(s) if s.pc==pc))
            {
                polls.push(Poll::Call(pc));
            }
        }
    }
    for number in 0..=work.scopes.len() {
        let base =
            WorkingSet::base(number).ok_or_else(|| invalid("invalid SSA scope key range"))?;
        let source = if number == 0 {
            source
        } else {
            let scope = work.scopes[number - 1];
            if scope.call >= base || entries.insert(scope.call, scope).is_some() {
                return Err(invalid("invalid SSA scope tree"));
            }
            let valid = ops
                .get(&scope.call)
                .into_iter()
                .flatten()
                .filter(|(_, op)| {
                    snapshot(op).is_some_and(|args| {
                        let first = work.scope(scope.call).map_or(0, |parent| parent.operands);
                        args.scalars.first.checked_add(first) == Some(scope.arguments.first)
                            && args.scalars.count == scope.arguments.count
                    })
                })
                .any(|&(_, op)| match op {
                    Op::Direct(site) => {
                        site.target == scope.target
                            && site.captures.map(|c| (c.refs, c.scalars))
                                == scope.inputs.map(|c| (c.refs, c.scalars))
                    }
                    Op::Call(call) => match call.target {
                        CallTarget::Closure(_) => scope.inputs.is_some(),
                        CallTarget::Interface {
                            implementation: Some(target),
                            ..
                        } if target.index() == scope.target => input
                            .get(scope.target)
                            .and_then(Option::as_ref)
                            .is_some_and(|body| {
                                scope.inputs.is_some_and(|i| {
                                    i.refs == u16::from(!body.scalar_receiver)
                                        && i.scalars == u16::from(body.scalar_receiver)
                                })
                            }),
                        _ => false,
                    },
                    Op::Dispatch(_) => scope.inputs.is_some(),
                    _ => false,
                });
            if !valid {
                return Err(invalid("invalid SSA inline binding"));
            }
            let child = input
                .get(scope.target)
                .and_then(Option::as_ref)
                .ok_or_else(|| invalid("missing SSA inline target"))?;
            instance(body, child, scope, budget, cancel)?;
            child
        };
        let region = number
            .checked_sub(1)
            .and_then(|i| fragments.get(&work.scopes[i].call));
        for (id, block) in source.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            if region.is_some_and(|r| r.blocks.binary_search(&id).is_err()) {
                continue;
            }
            budget.spend(
                block.instructions.len() + 1,
                (block.instructions.len() + 1) * 64,
            )?;
            for op in &block.instructions {
                if let Some(Poll::Call(pc)) = Poll::before(op) {
                    polls.push(Poll::Call(base + pc));
                }
                if let Some(pc) = origin(op) {
                    ops.entry(base + pc).or_default().push((source, op));
                }
                if let Op::CopyRoot { src, dst } = *op
                    && let (Ty::Root(a), Ty::Root(b)) = (ty(source, src)?, ty(source, dst)?)
                {
                    casts.insert((a, b));
                }
            }
            if let Some(poll) = Poll::edge(&block.terminator) {
                polls.push(match poll {
                    Poll::Taken(pc) => Poll::Taken(base + pc),
                    Poll::Jump(pc) => Poll::Jump(base + pc),
                    Poll::Call(pc) => Poll::Call(base + pc),
                });
            }
            if let Some(pc) = terminal(&block.terminator) {
                exits.insert(base + pc, (source, &block.terminator));
            }
        }
    }
    let mut remaining = Vec::new();
    for (id, (block, values)) in body.blocks.iter().zip(nodes).enumerate() {
        check_cancel(cancel)?;
        for (op, actual) in block.instructions.iter().zip(values) {
            remaining.extend(Poll::before(op));
            if let Op::CopyRoot { src, dst } = *op
                && let (Ty::Root(a), Ty::Root(b)) = (ty(body, src)?, ty(body, dst)?)
                && a != b
                && !casts.contains(&(a, b))
            {
                return Err(invalid("SSA root conversion signature"));
            }
            let Some(pc) = origin(op) else { continue };
            if let Op::FrameFits {
                dst,
                need,
                check_captures,
                ..
            } = *op
            {
                let Some(fragment) = fragments.get(&pc) else {
                    return Err(invalid("missing SSA partial call"));
                };
                // Any deferred retention check must guard the bypass,
                // even when the decision has a constant result.
                let slow = &body.blocks[fragment.residual].instructions;
                if check_captures
                    != slow
                        .iter()
                        .any(|op| matches!(op, Op::Allocate(plan) if plan.site.requires_host_check))
                    || body.value_type(dst) != Some(ValueType::Bool)
                    || !ops.get(&pc).into_iter().flatten().any(|&(_, op)| {
                        let Op::Direct(site) = op else { return false };
                        input
                            .get(site.target)
                            .and_then(Option::as_ref)
                            .and_then(|child| JitCapacity::frame(body, site, child))
                            .is_some_and(|(n, _)| n == need)
                    })
                {
                    return Err(invalid("invalid SSA call admission"));
                }
                continue;
            }
            if let Op::Poll { .. } = op {
                let displaced = work
                    .scope(pc)
                    .and_then(|s| fragments.get(&s.call))
                    .is_some_and(|f| f.success == id)
                    && ops
                        .get(&pc)
                        .is_some_and(|ops| ops.iter().any(|(_, o)| matches!(o, Op::Direct(_))));
                if !displaced
                    && !entries.contains_key(&pc)
                    && !ops.get(&pc).is_some_and(|list| {
                        list.iter().any(|(_, op)| matches!(op, Op::Poll { .. }))
                    })
                {
                    return Err(invalid("unbound SSA call poll"));
                }
                continue;
            }
            if let Op::Field {
                layout,
                transfer,
                receiver,
                ..
            } = *op
                && layout.shape == FieldShape::Prefix
            {
                let scope = entries
                    .get(&pc)
                    .ok_or_else(|| invalid("receiver outside inline scope"))?;
                let inputs = scope
                    .inputs
                    .ok_or_else(|| invalid("receiver on ordinary call"))?;
                let child = input[scope.target].as_ref().expect("present child");
                let (dst, index) = match transfer {
                    Transfer::ReadRoot(dst) => {
                        (dst, child.param_count + usize::from(layout.ordinal))
                    }
                    Transfer::ReadScalar(dst) => (dst, usize::from(layout.ordinal)),
                    _ => return Err(invalid("invalid hidden input")),
                };
                if (layout.refs, layout.scalars, receiver)
                    != (inputs.refs, inputs.scalars, inputs.receiver)
                    || layout.word(transfer).is_none()
                    || ty(body, dst)? != ty(child, index as u32)?
                {
                    return Err(invalid("invalid SSA receiver prefix"));
                }
                continue;
            }
            // Only the argument representation and the placement of the
            // poll change. Keep the original direct-call signature checks.
            let (direct, inputs);
            let (op, actual) = if let Op::Probe { call, view: borrow } = op {
                let leaf = input
                    .get(call.target)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| invalid("missing private decision"))?;
                if call.captures.is_some()
                    || !call.args.deferred
                    || !matches!(call.result, JitSlot::Scalar(_))
                    || !work
                        .scope(pc)
                        .is_some_and(|s| fragments.contains_key(&s.call))
                {
                    return Err(invalid("invalid private decision"));
                }
                for b in &leaf.blocks {
                    budget.spend(1 + b.instructions.len(), 0)?;
                    if !prefix::control(&b.terminator) || !b.instructions.iter().all(prefix::total)
                    {
                        return Err(invalid("private decision may observe a borrowed root"));
                    }
                }
                if let Some((i, site)) = *borrow {
                    let root = call.args.deferred_roots(&body.ssa.operands)[i];
                    let origins = ops
                        .get(&(site.pc as usize))
                        .ok_or_else(|| invalid("missing SSA factory"))?;
                    view(body, root, site, origins, budget)?;
                }
                direct = Op::Direct(call.clone());
                inputs = Values::instruction(&direct, body, budget)?;
                (&direct, &inputs)
            } else {
                (op, actual)
            };
            let key = identity(op);
            let scope = work.scope(pc);
            let mut matched = false;
            for &(source, original) in ops.get(&pc).into_iter().flatten() {
                budget.spend(1, 0)?;
                if scalarized_product(body, op, source, original, budget)? {
                    matched = true;
                    break;
                }
                let mut expected = identity(original);
                if let Some(scope) = scope {
                    relocate(&mut expected, pc - WorkingSet::word(pc), scope.operands);
                }
                let original = Values::instruction(original, source, budget)?;
                // Equal scalar types cannot distinguish a tag from its payload,
                // or a Buffer index from a field or another component.
                let product = matches!(
                    op,
                    Op::Primitive {
                        kind: InstalledOp::ReadProduct { .. } | InstalledOp::WriteProduct { .. },
                        ..
                    }
                );
                if (product || (matches!(op, Op::Enum { .. }) && scope.is_some()))
                    && !original
                        .reads
                        .iter()
                        .chain(&original.writes)
                        .map(|&(id, _)| match scope {
                            Some(scope) => scope.definition(id, &body.ssa.operands),
                            None => Some(id),
                        })
                        .eq(actual
                            .reads
                            .iter()
                            .chain(&actual.writes)
                            .map(|&(id, _)| Some(id)))
                {
                    continue;
                }
                if expected == key && same_types(body, actual, source, &original)? {
                    matched = true;
                    break;
                }
            }
            if !matched {
                return Err(invalid(format!(
                    "SSA operation signature or origin at {pc}"
                )));
            }
        }
        let term = &block.terminator;
        remaining.extend(Poll::edge(term));
        if let Some(pc) = terminal(term) {
            let &(source, expected) = exits
                .get(&pc)
                .ok_or_else(|| invalid("SSA terminal origin"))?;
            if !same_site(term, expected) {
                return Err(invalid("SSA terminal origin mismatch"));
            }
            if !same_types(
                body,
                values.last().expect("terminator"),
                source,
                &Values::terminator(expected),
            )? {
                return Err(invalid(if matches!(term, Term::Return { .. }) {
                    "SSA return type mismatch"
                } else {
                    "SSA terminal signature"
                }));
            }
        }
    }
    polls.sort_unstable();
    remaining.sort_unstable();
    if polls != remaining {
        return Err(invalid("SSA changed cancellation poll ownership"));
    }
    Ok(())
}
