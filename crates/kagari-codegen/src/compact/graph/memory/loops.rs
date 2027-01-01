//! Hoist nontrapping scalar reads from the must-execute loop prefix. An edge
//! block keeps zero-trip paths, polls, staged arguments and joins intact.
use super::{BTreeSet, Changes, Error, Field, Home, JitBody, Op, Search, check_cancel};

use kagari_exec::jit::{
    JitBlock, JumpKind, ScalarCondition, ScalarOperand, ScalarTerminator as Term, Transfer,
};
use std::mem;

#[cfg(test)]
mod tests;

pub(super) struct Move {
    header: usize,
    from: usize,
    split: bool,
    sources: Vec<usize>,
    defs: BTreeSet<u32>,
}

impl Move {
    pub(super) fn apply(self, body: &mut JitBody) {
        let mut moved = Vec::with_capacity(self.defs.len());
        for source in self.sources {
            body.blocks[source].instructions.retain(|op| {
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
        }
        if !self.split {
            body.blocks[self.from].instructions.extend(moved);
            return;
        }
        let block = &body.blocks[self.header];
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

// Only the first visit needs to pass this test. Substitute the external
// join row simultaneously, never a backedge value or a matching bank home.
fn guarded_target(body: &JitBody, header: usize, from: usize) -> Option<usize> {
    let Term::Branch {
        condition: guard,
        yes: enter,
        no: skip,
    } = body.blocks[from].terminator
    else {
        return None;
    };
    let block = &body.blocks[header];
    let Term::Branch { condition, yes, no } = block.terminator else {
        return None;
    };
    let source = |id| {
        block
            .parameters
            .get(&body.ssa.joins)
            .and_then(|join| join.inputs(from as u32))
            .and_then(|mut row| row.find_map(|(dst, src)| (dst == id).then_some(src)))
            .unwrap_or(id)
    };
    let first = match condition {
        ScalarCondition::Truthy(id) => ScalarCondition::Truthy(source(id)),
        ScalarCondition::EqualI32 { lhs, rhs } => ScalarCondition::EqualI32 {
            lhs: source(lhs),
            rhs: source(rhs),
        },
        ScalarCondition::LessI32 { lhs, rhs } => ScalarCondition::LessI32 {
            lhs: source(lhs),
            rhs: match rhs {
                ScalarOperand::Slot(id) => ScalarOperand::Slot(source(id)),
                immediate => immediate,
            },
        },
    };
    (enter != skip && guard == first).then_some(if enter == header { yes } else { no })
}

impl Search<'_> {
    // Include every latch and the suffix after the read. Only a successful
    // proof may add dependencies on current callees to the transaction.
    fn invariant_field(
        &mut self,
        field: Field,
        members: &BTreeSet<usize>,
        edits: &mut Changes,
    ) -> Result<bool, Error> {
        if field.layout.shape.stable() {
            return Ok(true);
        }
        let mut bound = Vec::new();
        for &id in members {
            check_cancel(self.cancel)?;
            self.budget.spend(1, 0)?;
            for other in &self.body.blocks[id].instructions {
                check_cancel(self.cancel)?;
                self.budget.spend(1, 0)?;
                if self.kills(other, field, &mut bound)? {
                    return Ok(false);
                }
            }
        }
        edits.bound.append(&mut bound);
        Ok(true)
    }

    fn hoist_loop(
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
        let mut local = BTreeSet::new();
        let mut defs = BTreeSet::new();
        let mut sources = Vec::new();
        let mut id = header;
        loop {
            check_cancel(self.cancel)?;
            self.budget.spend(1, 0)?;
            let block = &self.body.blocks[id];
            if let Some(join) = block.parameters.get(&self.body.ssa.joins) {
                self.budget
                    .spend(join.columns().len(), join.columns().len() * 48)?;
                local.extend(join.parameters());
            }
            let before = defs.len();
            let mut reaches_end = true;
            for (i, op) in block.instructions.iter().enumerate() {
                check_cancel(self.cancel)?;
                self.budget.spend(1, 0)?;
                // A local effect classification alone does not exclude a bounds
                // or arithmetic fault. Do not speculate past a possible exit.
                let (receiver, transfer) = match op {
                    Op::Constant { .. } | Op::Copy { .. } | Op::Hash { .. } => continue,
                    Op::CopyRoot { dst, .. } => {
                        self.budget.spend(1, 48)?;
                        local.insert(*dst);
                        continue;
                    }
                    Op::Field {
                        receiver, transfer, ..
                    } => (receiver, transfer),
                    _ => {
                        reaches_end = false;
                        break;
                    }
                };
                let Some(field) = self.field(op).filter(|f| !f.store) else {
                    reaches_end = false;
                    break;
                };
                let Home::Root(home) = self.body.ssa.homes[*receiver as usize] else {
                    continue;
                };
                if (id != header && !matches!(transfer, Transfer::ReadScalar(_)))
                    || local.contains(receiver)
                    || !unique[home as usize]
                    || edits.copies.contains_key(&(id, i))
                    || !self.invariant_field(field, members, edits)?
                {
                    continue;
                }
                self.budget.spend(1, 128)?;
                defs.insert(field.values.as_slice()[0]);
            }
            if defs.len() != before {
                self.budget.spend(1, 32)?;
                sources.push(id);
            }
            if !reaches_end {
                break;
            }
            let next = match block.terminator {
                Term::Jump {
                    target,
                    kind: JumpKind::Forward | JumpKind::Fallthrough,
                } => target,
                Term::Branch { .. } if id == header => {
                    let Some(target) = guarded_target(self.body, header, from) else {
                        break;
                    };
                    target
                }
                _ => break,
            };
            // A single-entry chain excludes nested headers and side entrances.
            // Its only possible local receiver definitions are in `local`.
            if next == header
                || !members.contains(&next)
                || self.dom.predecessors[next].as_slice() != [id as u32]
            {
                break;
            }
            id = next;
        }
        if !defs.is_empty() {
            edits.moves.push(Move {
                header,
                from,
                split,
                sources,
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
        for (head, members) in &self.dom.loops {
            check_cancel(self.cancel)?;
            let mut external = self.dom.predecessors[*head]
                .iter()
                .map(|&p| p as usize)
                .filter(|p| !members.contains(p));
            if let (Some(from), None) = (external.next(), external.next())
                && from < self.body.blocks.len()
            {
                self.hoist_loop(*head, from, members, edits, &unique)?;
            }
        }
        Ok(())
    }
}
