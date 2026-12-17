//! Hoist nontrapping scalar reads from natural loop headers. An edge
//! block keeps zero-trip paths, polls, staged arguments and joins intact.
use super::{BTreeSet, Changes, Error, Home, JitBody, Op, Search, check_cancel};
use crate::compact::graph::values::{Bank, Values};
use kagari_exec::jit::{JitBlock, JumpKind, ScalarTerminator as Term, Transfer};
use std::mem;

pub(super) struct Move {
    header: usize,
    from: usize,
    split: bool,
    defs: BTreeSet<u32>,
}

impl Move {
    pub(super) fn apply(self, body: &mut JitBody) {
        let mut moved = Vec::with_capacity(self.defs.len());
        let block = &mut body.blocks[self.header];
        block.instructions.retain(|op| {
            let first = match op {
                Op::Field {
                    transfer: Transfer::ReadScalar(dst),
                    ..
                } => *dst,
                Op::Field {
                    transfer: Transfer::ReadGroup(dst),
                    ..
                } => dst.as_slice()[0],
                _ => return true,
            };
            if !self.defs.contains(&first) {
                return true;
            }
            moved.push(op.clone());
            false
        });
        if !self.split {
            body.blocks[self.from].instructions.extend(moved);
            return;
        }
        let staged_entry = block.staged_entry;
        let parameters = block.parameters;
        let index = body.blocks.len();
        let Term::Branch { yes, no, .. } = &mut body.blocks[self.from].terminator else {
            unreachable!()
        };
        for target in [yes, no] {
            if *target == self.header {
                *target = index;
            }
        }
        parameters.split_predecessor(&mut body.ssa.joins, self.from as u32, index as u32);
        body.blocks.push(JitBlock {
            parameters: Default::default(),
            staged_entry,
            instructions: moved,
            terminator: Term::Jump {
                target: self.header,
                kind: JumpKind::Forward,
            },
        });
    }
}

impl Search<'_> {
    fn natural_loop(&mut self, head: usize, latches: Vec<usize>) -> Result<BTreeSet<usize>, Error> {
        let mut members = BTreeSet::from([head]);
        let mut todo = latches;
        while let Some(id) = todo.pop() {
            check_cancel(self.cancel)?;
            if members.insert(id) {
                let preds = &self.dom.predecessors[id];
                self.budget.spend(preds.len() + 1, 64 + preds.len() * 8)?;
                todo.extend(preds.iter().map(|&p| p as usize));
            }
        }
        Ok(members)
    }

    fn hoist_header(
        &mut self,
        header: usize,
        from: usize,
        members: &BTreeSet<usize>,
        edits: &mut Changes,
        unique: &[bool],
    ) -> Result<(), Error> {
        let split = match self.body.blocks[from].terminator {
            Term::Jump {
                kind: JumpKind::Forward | JumpKind::Fallthrough,
                ..
            } => false,
            Term::Branch { .. } => true,
            _ => return Ok(()),
        };
        let block = &self.body.blocks[header];
        let mut local = BTreeSet::new();
        if let Some(join) = block.parameters.get(&self.body.ssa.joins) {
            self.budget
                .spend(join.columns().len(), join.columns().len() * 48)?;
            local.extend(join.parameters());
        }
        let mut defs = BTreeSet::new();
        'loads: for (i, op) in block.instructions.iter().enumerate() {
            check_cancel(self.cancel)?;
            for (id, kind) in Values::instruction(op, self.body, self.budget)?.writes {
                if kind == Bank::Root {
                    self.budget.spend(1, 48)?;
                    local.insert(id);
                }
            }
            let Op::Field { receiver, .. } = *op else {
                continue;
            };
            let Some(field) = self.field(op) else {
                continue;
            };
            let Home::Root(home) = self.body.ssa.homes[receiver as usize] else {
                continue;
            };
            if field.store
                || local.contains(&receiver)
                || !unique[home as usize]
                || edits.copies.contains_key(&(header, i))
            {
                continue;
            }
            let mut bound = false;
            if !field.layout.shape.stable() {
                for &id in members {
                    for other in &self.body.blocks[id].instructions {
                        check_cancel(self.cancel)?;
                        self.budget.spend(1, 0)?;
                        if self.kills(other, field, &mut bound) {
                            continue 'loads;
                        }
                    }
                }
            }
            self.budget.spend(1, 128)?;
            edits.bound |= bound;
            defs.insert(field.values.as_slice()[0]);
        }
        if !defs.is_empty() {
            edits.moves.push(Move {
                header,
                from,
                split,
                defs,
            });
            edits.growth += if split { 2 } else { 0 };
        }
        Ok(())
    }

    pub(super) fn hoist(&mut self, edits: &mut Changes) -> Result<(), Error> {
        // A physical root remains a recoverable home. Restrict motion
        // to a single assignment so no loop write can recycle that home.
        let mut seen = vec![false; self.body.refs.len()];
        let mut unique = vec![true; seen.len()];
        for &home in &self.body.ssa.homes {
            if let Home::Root(r) = home
                && mem::replace(&mut seen[r as usize], true)
            {
                unique[r as usize] = false;
            }
        }
        for &head in self.dom.order.iter().skip(1) {
            check_cancel(self.cancel)?;
            let (latches, external): (Vec<_>, Vec<_>) = self.dom.predecessors[head]
                .iter()
                .map(|&p| p as usize)
                .partition(|&p| self.dom.dominates(head, p));
            if !latches.is_empty()
                && let &[from] = external.as_slice()
            {
                let members = self.natural_loop(head, latches)?;
                self.hoist_header(head, from, &members, edits, &unique)?;
            }
        }
        Ok(())
    }
}
