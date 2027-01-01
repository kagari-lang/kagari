//! Scalar replacement for unobserved aggregate identities. Track allocation
//! definitions through copies, including those introduced at call boundaries.
//! A field may need a loop-carried value. Distinct object identities never
//! merge, and no temporary root can cross a collecting operation.
mod sink;
#[cfg(test)]
mod tests;

use super::{
    Analysis, Budget, check_cancel, exhausted, flow,
    values::{Bank, Values},
};
use crate::diagnostic::BackendCompileError as Error;
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::{
    abi::representation::builtin_representation,
    jit::{
        BlockParams, Constructor, ConstructorKind, Home, JitBody, JitInstruction as Op, Join,
        NativeEffect, ProductTransfer, Transfer,
    },
    layout::logical::{Component, Kind},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

type Point = (usize, usize);

fn construction(op: &Op) -> Option<Constructor> {
    match op {
        Op::Construct(site) => Some(*site),
        Op::Allocate(plan) => Some(plan.site),
        _ => None,
    }
}

pub(super) fn constructor(op: &Op) -> Option<Constructor> {
    let site = construction(op)?;
    (!site.requires_host_check
        && (site.args.roots == 0 || site.args.deferred)
        && matches!(
            site.kind,
            ConstructorKind::Struct | ConstructorKind::Tuple | ConstructorKind::Closure(_)
        ))
    .then_some(site)
}

// Inspect the committed graph, not speculative retries. A body containing
// only checked closures may never enter replace; a residual is a successful
// sink, not a failed attempt to promote the original allocation.
#[cfg(any(feature = "jit-dump", test))]
pub(super) fn retained_closures(body: &JitBody, mut emit: impl FnMut(usize, usize, &'static str)) {
    let working = &body.ssa.working;
    for (b, block) in body.blocks.iter().enumerate() {
        for (i, op) in block.instructions.iter().enumerate() {
            let Some(site) = construction(op) else {
                continue;
            };
            let ConstructorKind::Closure(target) = site.kind else {
                continue;
            };
            if working.fragments.iter().any(|f| f.residual == b) {
                continue;
            }
            let reason = if site.args.roots != 0 && !site.args.deferred {
                "staged-captures"
            } else if site.requires_host_check && Source::of(&block.instructions, i).is_none() {
                "host-check-without-admission"
            } else {
                "retained"
            };
            emit(working.physical(site.pc as usize), target.index(), reason);
        }
    }
}

pub(super) fn has_candidates(body: &JitBody) -> bool {
    body.blocks
        .iter()
        .any(|b| (0..b.instructions.len()).any(|i| Source::of(&b.instructions, i).is_some()))
}

#[derive(Clone, Copy)]
enum Source {
    Constructor(Constructor),
    Array { dst: u32, scalars: u16 },
}

impl Source {
    fn of(ops: &[Op], i: usize) -> Option<Self> {
        let op = &ops[i];
        // Only a physical closure immediately before a partial call
        // can move its retention test to the same admission branch.
        if let [Op::Allocate(plan), Op::FrameFits { .. }, ..] = &ops[i..]
            && plan.site.requires_host_check
            && plan.site.args.deferred
            && matches!(plan.site.kind, ConstructorKind::Closure(_))
        {
            return Some(Self::Constructor(plan.site));
        }
        if let Op::ProductArray {
            layout,
            transfer: ProductTransfer::ReadRoot(dst),
            ..
        } = op
        {
            return Some(Self::Array {
                dst: *dst,
                scalars: layout.words().try_into().ok()?,
            });
        }
        constructor(op).map(Self::Constructor)
    }

    fn dst(self) -> u32 {
        match self {
            Self::Constructor(site) => site.dst,
            Self::Array { dst, .. } => dst,
        }
    }

    fn counts(self) -> (u16, u16) {
        match self {
            Self::Constructor(site) => (site.args.roots, site.args.scalars.count),
            Self::Array { scalars, .. } => (0, scalars),
        }
    }
}

fn product_fields(body: &JitBody, id: u32) -> Option<&[Component]> {
    let ty = body.root_type(id)?.semantic_type();
    let value = body.ssa.applications.as_ref()?.values.get(ty)?;
    (value.kind == Kind::Product).then(|| value.cases[0].fields.as_ref())
}

struct Object {
    site: Source,
    stores: Vec<Point>,
    view: Option<(Point, usize)>,
    at: Point,
    fields: BTreeMap<usize, Vec<(usize, usize, Transfer)>>,
    writes: BTreeSet<usize>,
    aliases: BTreeSet<u32>,
    copies: Vec<Point>,
    escapes: BTreeSet<Point>,
}

fn transfer_width(transfer: Transfer) -> usize {
    match transfer {
        Transfer::ReadGroup(words) | Transfer::WriteGroup(words) => words.width(),
        _ => 1,
    }
}

impl Object {
    /// Account for every use, including the root half of argument snapshots.
    /// A private read of an object stored in a field does not make that
    /// other object private. An identity comparison is always observable.
    fn analyze(
        &mut self,
        body: &JitBody,
        facts: &Analysis,
        nodes: &[Vec<Values>],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<bool, Error> {
        let aliases = &mut self.aliases;
        let counts = self.site.counts();
        if let Source::Array { dst, scalars } = self.site {
            // A one-field wrapper can reuse its child's byte layout. Its
            // declared field would still require a managed projection.
            let Some(fields) = product_fields(body, dst) else {
                return Ok(false);
            };
            budget.spend(fields.len(), 0)?;
            if fields.len() != usize::from(scalars)
                || fields.iter().any(|f| !matches!(f.kind, Kind::Scalar(_)))
            {
                return Ok(false);
            }
        }
        for &b in &facts.dominance.order {
            check_cancel(cancel)?;
            let block = &body.blocks[b];
            for (i, op) in block.instructions.iter().enumerate() {
                budget.spend(1, 0)?;
                if let Op::CopyRoot { src, dst } = *op
                    && aliases.contains(&src)
                {
                    budget.spend(1, 48)?;
                    aliases.insert(dst);
                    self.copies.push((b, i));
                }
            }
        }
        for (b, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            if let Some(join) = block.parameters.get(&body.ssa.joins) {
                budget.spend(join.input_count(), 0)?;
                if join
                    .columns()
                    .any(|(_, args)| args.iter().any(|id| aliases.contains(id)))
                {
                    return Ok(false);
                }
            }
            for (i, node) in nodes[b].iter().enumerate() {
                budget.spend(1 + node.reads.len(), 0)?;
                let op = block.instructions.get(i);
                if let Some(Op::ProductArray {
                    layout,
                    transfer: ProductTransfer::WriteRoot(src),
                    ..
                }) = op
                    && aliases.contains(src)
                    && counts.0 == 0
                    && usize::from(counts.1) == layout.words()
                    && let Some(fields) = product_fields(body, *src)
                {
                    budget.spend(fields.len(), fields.len() * 8)?;
                    if fields.len() == layout.words()
                        && fields.iter().all(|f| matches!(f.kind, Kind::Scalar(_)))
                    {
                        // This use becomes an indivisible checked scalar store.
                        // It will no longer publish a root or call Runtime.
                        self.stores.push((b, i));
                        continue;
                    }
                }
                if op.is_some_and(|op| facts.guards.effect(op) == NativeEffect::Runtime)
                    && let Some(live) = facts.live_roots.get(&(b, i))
                {
                    budget.spend(live.len(), 0)?;
                    if live.iter().any(|id| aliases.contains(id)) {
                        self.escapes.insert((b, i));
                    }
                }
                if !node
                    .reads
                    .iter()
                    .any(|(id, k)| *k != Bank::Scalar && aliases.contains(id))
                {
                    continue;
                }
                if matches!(op, Some(Op::CopyRoot { .. })) {
                    continue;
                }
                if let Some(Op::Probe { call, .. }) = op
                    && matches!(
                        self.site,
                        Source::Constructor(Constructor {
                            kind: ConstructorKind::Struct | ConstructorKind::Tuple,
                            ..
                        })
                    )
                    && counts.0 == 0
                {
                    for (n, id) in call
                        .args
                        .deferred_roots(&body.ssa.operands)
                        .iter()
                        .enumerate()
                    {
                        // A single private input can reuse the outgoing
                        // argument area. Keep aliases in ordinary storage.
                        if aliases.contains(id) && self.view.replace(((b, i), n)).is_some() {
                            return Ok(false);
                        }
                    }
                    continue;
                }
                let Some(Op::Field {
                    receiver,
                    layout,
                    transfer,
                    ..
                }) = op
                else {
                    self.escapes.insert((b, i));
                    continue;
                };
                let (receiver, layout, transfer) = (*receiver, *layout, *transfer);
                if !aliases.contains(&receiver)
                    || (layout.refs, layout.scalars) != counts
                    || matches!(transfer,Transfer::WriteRoot(id) if aliases.contains(&id))
                {
                    self.escapes.insert((b, i));
                    continue;
                }
                let Some(word) = layout.word(transfer) else {
                    return Ok(false);
                };
                let start = word as usize;
                if matches!(
                    transfer,
                    Transfer::WriteRoot(_) | Transfer::WriteScalar(_) | Transfer::WriteGroup(_)
                ) {
                    self.writes.extend(start..start + transfer_width(transfer));
                }
                budget.spend(1, 128)?;
                self.fields.entry(b).or_default().push((i, start, transfer));
            }
        }
        // Borrowing and capture checks both need the original producer
        // on the residual arm. Never promote the object unconditionally.
        if self.escapes.is_empty()
            && (self.view.is_some()
                || matches!(self.site, Source::Constructor(site) if site.requires_host_check))
        {
            return Ok(false);
        }
        Ok(self.stores.is_empty() || self.writes.is_empty())
    }

    fn initial(&self, body: &mut JitBody, edits: &mut Edits) -> Result<(Vec<u32>, Vec<Op>), Error> {
        let args = match self.site {
            Source::Array { dst, .. } => {
                let fields = product_fields(body, dst).ok_or_else(exhausted)?;
                let mut initial = Vec::with_capacity(fields.len());
                for field in fields {
                    let Kind::Scalar(ty) = field.kind else {
                        return Err(exhausted());
                    };
                    initial.push(edits.define(Home::Value(builtin_representation(ty))));
                }
                let mut read = body.blocks[self.at.0].instructions[self.at.1].clone();
                let Op::ProductArray { transfer, .. } = &mut read else {
                    unreachable!()
                };
                *transfer = ProductTransfer::Read(initial.clone().into_boxed_slice());
                return Ok((initial, vec![read]));
            }
            Source::Constructor(site) => site.args,
        };
        let roots = usize::from(args.roots);
        let first = args.scalars.first as usize;
        let scalars = usize::from(args.scalars.count);
        let width = roots + scalars;
        let mut initial = Vec::with_capacity(width);
        let mut create = vec![];
        for &src in args.deferred_roots(&body.ssa.operands) {
            let home = u16::try_from(body.ssa.working.roots.len()).map_err(|_| exhausted())?;
            let ty = body.root_type(src).ok_or_else(exhausted)?.clone();
            body.ssa.working.roots.push(ty);
            let dst = edits.define(Home::Local(home));
            create.push(Op::CopyRoot { dst, src });
            initial.push(dst);
        }
        initial.extend_from_slice(&body.ssa.operands[first..first + scalars]);
        Ok((initial, create))
    }

    fn promote(
        &self,
        body: &mut JitBody,
        facts: &Analysis,
        edits: &mut Edits,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let roots = usize::from(self.site.counts().0);
        let (initial, mut create) = self.initial(body, edits)?;
        let width = initial.len();
        // Keep the physical root initialized. No heap pointer is published
        // for the private identity, even if its original home is reused.
        create.push(Op::ClearRoot {
            dst: self.site.dst(),
        });
        for &(b, i) in &self.stores {
            check_cancel(cancel)?;
            let mut store = body.blocks[b].instructions[i].clone();
            let Op::ProductArray { transfer, .. } = &mut store else {
                unreachable!()
            };
            *transfer = ProductTransfer::Write(initial.clone().into_boxed_slice());
            edits.replace.insert((b, i), vec![store]);
        }
        edits.replace.insert(self.at, create);
        let mut live = BTreeSet::new();
        let mut work = self.fields.keys().copied().collect::<Vec<_>>();
        while let Some(b) = work.pop() {
            check_cancel(cancel)?;
            if live.insert(b) && b != self.at.0 {
                let preds = &facts.dominance.predecessors[b];
                budget.spend(1 + preds.len(), 64 + preds.len() * 8)?;
                work.extend(preds.iter().map(|&p| p as usize));
            }
        }
        let mut ends = BTreeMap::<usize, Vec<u32>>::new();
        let mut parameters = Vec::new();
        for &b in &facts.dominance.order {
            if !live.contains(&b) {
                continue;
            }
            check_cancel(cancel)?;
            let preds = &facts.dominance.predecessors[b];
            budget.spend(width + 1, width * 8 + 64)?;
            let mut state = if b == self.at.0 || self.writes.is_empty() {
                initial.clone()
            } else if let &[pred] = preds.as_slice() {
                ends.get(&(pred as usize)).ok_or_else(exhausted)?.clone()
            } else {
                let mut state = initial.clone();
                for &field in &self.writes {
                    budget.spend(preds.len() + 1, preds.len() * 4 + 96)?;
                    let value = state[field];
                    let home = if field < roots {
                        edits.homes[value as usize]
                    } else {
                        Home::Value(body.value_type(value).ok_or_else(exhausted)?)
                    };
                    let dst = edits.define(home);
                    parameters.push((b, field, dst));
                    state[field] = dst;
                }
                state
            };
            if let Some(ops) = self.fields.get(&b) {
                for &(i, field, transfer) in ops {
                    let mut ops = Vec::new();
                    match transfer {
                        Transfer::ReadRoot(dst) => ops.push(Op::CopyRoot {
                            dst,
                            src: state[field],
                        }),
                        Transfer::ReadScalar(dst) => ops.push(Op::Copy {
                            dst,
                            src: state[field],
                        }),
                        Transfer::ReadGroup(words) => {
                            for (n, &dst) in words.as_slice().iter().enumerate() {
                                ops.push(Op::Copy {
                                    dst,
                                    src: state[field + n],
                                });
                            }
                        }
                        Transfer::WriteRoot(src) => {
                            let dst = edits.define(edits.homes[state[field] as usize]);
                            ops.push(Op::CopyRoot { dst, src });
                            state[field] = dst;
                        }
                        Transfer::WriteScalar(src) => state[field] = src,
                        Transfer::WriteGroup(words) => {
                            state[field..field + words.width()].copy_from_slice(words.as_slice())
                        }
                    }
                    edits.replace.insert((b, i), ops);
                }
            }
            ends.insert(b, state);
        }
        for (b, field, dst) in parameters {
            let preds = &facts.dominance.predecessors[b];
            if preds
                .iter()
                .any(|&p| p == BlockParams::ENTRY || !ends.contains_key(&(p as usize)))
            {
                return Err(exhausted());
            }
            body.blocks[b].parameters.push(
                &mut edits.joins,
                preds,
                dst,
                preds.iter().map(|&p| ends[&(p as usize)][field]),
            );
        }
        Ok(())
    }
}

struct Edits {
    insert: Vec<(usize, Op)>,
    replace: BTreeMap<Point, Vec<Op>>,
    homes: Vec<Home>,
    joins: Vec<Join>,
}

impl Edits {
    fn define(&mut self, home: Home) -> u32 {
        let id = self.homes.len() as u32;
        self.homes.push(home);
        id
    }
}

pub(super) fn replace(
    body: &mut JitBody,
    original: &JitBody,
    facts: &Analysis,
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<(bool, BTreeSet<usize>), Error> {
    #[cfg(feature = "jit-call-controls")]
    let _escape = timing::nested("escape");
    let mut sinks = BTreeSet::new();
    if !has_candidates(body) {
        return Ok((false, sinks));
    }
    let nodes = flow::operands(body, budget, cancel)?;
    let mut objects = Vec::new();
    for (b, block) in body.blocks.iter().enumerate() {
        check_cancel(cancel)?;
        // Staging is frame state even for a constructor with no
        // incoming references. Keep its original retirement point.
        let mut staged = block.staged_entry != 0;
        for (i, op) in block.instructions.iter().enumerate() {
            let active = staged;
            if op.consumes_window() {
                staged = false;
            } else if matches!(op, Op::StageRoot { .. }) {
                staged = true;
            }
            if active {
                continue;
            }
            let Some(site) = Source::of(&block.instructions, i) else {
                continue;
            };
            let mut object = Object {
                site,
                at: (b, i),
                fields: BTreeMap::new(),
                writes: BTreeSet::new(),
                aliases: BTreeSet::from([site.dst()]),
                stores: vec![],
                view: None,
                copies: vec![],
                escapes: BTreeSet::new(),
            };
            if object.analyze(body, facts, &nodes, budget, cancel)? {
                let (roots, scalars) = site.counts();
                let width = usize::from(roots) + usize::from(scalars);
                budget.spend(width, width * 256)?;
                objects.push(object);
            }
        }
    }
    if objects.is_empty() {
        return Ok((false, sinks));
    }
    let mut edits = Edits {
        insert: vec![],
        replace: BTreeMap::new(),
        homes: body.ssa.homes.to_vec(),
        joins: vec![],
    };
    let mut motions = Vec::new();
    for object in &objects {
        if !object.escapes.is_empty()
            && let Some(motion) = object.placement(body, original, facts, &nodes, budget, cancel)?
        {
            motions.push((object, motion));
        }
    }
    edits.joins = mem::take(&mut body.ssa.joins).into_vec();
    for object in &objects {
        if object.escapes.is_empty() {
            object.promote(body, facts, &mut edits, budget, cancel)?;
        }
    }
    for (object, motion) in motions {
        sinks.insert(motion.at);
        motion.apply(body, object, facts, &mut edits)?;
    }
    let changed = !edits.replace.is_empty();
    for ((b, i), ops) in edits.replace.into_iter().rev() {
        body.blocks[b].instructions.splice(i..=i, ops);
    }
    for (b, op) in edits.insert.into_iter().rev() {
        body.blocks[b].instructions.insert(0, op);
    }
    body.ssa.joins = edits.joins.into_boxed_slice();
    body.ssa.homes = edits.homes.into_boxed_slice();
    Ok((changed, sinks))
}
