//! Scalar replacement for unobserved aggregate identities. Track allocation
//! definitions through copies, including those introduced at call boundaries.
//! A field may need a loop-carried value. Distinct object identities never
//! merge, and no temporary root can cross a collecting operation.
mod sink;

use super::{
    Analysis, Budget, check_cancel, exhausted, flow,
    values::{Bank, Values},
};
use crate::diagnostic::BackendCompileError as Error;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    BlockParams, Constructor, ConstructorKind, Home, JitBody, JitInstruction as Op, Join,
    NativeEffect, Transfer,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

type Point = (usize, usize);

pub(super) fn constructor(op: &Op) -> Option<Constructor> {
    let site = match op {
        Op::Construct(site) => *site,
        Op::Allocate(plan) => plan.site,
        _ => return None,
    };
    (!site.requires_host_check
        && (site.args.roots == 0 || site.args.deferred)
        && matches!(
            site.kind,
            ConstructorKind::Struct | ConstructorKind::Tuple | ConstructorKind::Closure(_)
        ))
    .then_some(site)
}

pub(super) fn has_candidates(body: &JitBody) -> bool {
    body.blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|op| constructor(op).is_some())
}

struct Object {
    site: Constructor,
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
        let args = self.site.args;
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
                    || layout.refs != args.roots
                    || layout.scalars != args.scalars.count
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
        Ok(true)
    }

    fn initial(&self, body: &mut JitBody, edits: &mut Edits) -> Result<(Vec<u32>, Vec<Op>), Error> {
        let args = self.site.args;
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
        let roots = usize::from(self.site.args.roots);
        let (initial, mut create) = self.initial(body, edits)?;
        let width = initial.len();
        // Keep the physical root initialized. No heap pointer is published
        // for the private identity, even if its original home is reused.
        create.push(Op::ClearRoot { dst: self.site.dst });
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
            let Some(site) = constructor(op) else {
                continue;
            };
            let mut object = Object {
                site,
                at: (b, i),
                fields: BTreeMap::new(),
                writes: BTreeSet::new(),
                aliases: BTreeSet::from([site.dst]),
                copies: vec![],
                escapes: BTreeSet::new(),
            };
            if object.analyze(body, facts, &nodes, budget, cancel)? {
                let width = usize::from(site.args.roots) + usize::from(site.args.scalars.count);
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
