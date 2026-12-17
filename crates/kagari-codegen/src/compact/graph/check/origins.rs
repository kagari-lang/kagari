//! Compare edited effects to the immutable projection. An operation owns
//! both its recovery site and its typed inputs, even for a sparse callee.
use super::{Op, Result, Term, Ty, Values, invalid, terminal, ty};
use crate::compact::graph::{Budget, Poll, check_cancel, origin};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    JitBody, JitSlot,
    rename::{self, Rename},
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
            a.site == b.site && a.low == b.low && a.values == b.values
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

pub(super) fn verify(
    body: &JitBody,
    source: &JitBody,
    nodes: &[Vec<Values>],
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<()> {
    cycles(body, cancel)?;
    if ptr::eq(body, source) {
        return Ok(());
    }
    let mut ops = BTreeMap::<_, Vec<_>>::new();
    let mut exits = BTreeMap::new();
    let mut polls = Vec::new();
    let mut casts = HashSet::new();
    for block in &source.blocks {
        check_cancel(cancel)?;
        for op in &block.instructions {
            polls.extend(Poll::before(op));
            if let Some(pc) = origin(op) {
                ops.entry(pc).or_default().push(op);
            }
            if let Op::CopyRoot { src, dst } = *op
                && let (Ty::Root(a), Ty::Root(b)) = (ty(source, src)?, ty(source, dst)?)
            {
                casts.insert((a, b));
            }
        }
        polls.extend(Poll::edge(&block.terminator));
        if let Some(pc) = terminal(&block.terminator) {
            exits.insert(pc, &block.terminator);
        }
    }
    let mut remaining = Vec::new();
    for (block, values) in body.blocks.iter().zip(nodes) {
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
            let key = identity(op);
            let mut matched = false;
            for &original in ops.get(&pc).into_iter().flatten() {
                budget.spend(1, 0)?;
                if identity(original) == key
                    && same_types(
                        body,
                        actual,
                        source,
                        &Values::instruction(original, source, budget)?,
                    )?
                {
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
            let expected = exits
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
