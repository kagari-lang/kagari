//! Relate an installed length to its exact receiver at guarded uses.
//! A positive unsigned comparison already checks the full index, even
//! when the loop has a non-unit step or the preceding addition wrapped.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    jit::{
        ArrayBounds, InstalledOp, Intrinsic, JitBody, JitInstruction, ScalarCondition,
        ScalarOperand, ScalarTerminator,
    },
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::ScalarOperation,
    },
};
use std::collections::{BTreeMap, BTreeSet};

/// Array operation PCs proven safe for this body in its current image.
/// The general entry cannot assume which length adapter is installed.
#[derive(Default)]
pub struct Bounds(BTreeSet<usize>);

#[derive(Clone, Copy, Eq, PartialEq)]
struct Guard {
    receiver: u32,
    index: u32,
}

#[derive(Clone, Copy, Default)]
struct Incoming {
    remaining: usize,
    common: Option<Guard>,
}

impl Bounds {
    /// Whether the original array access at this word needs no bounds branch.
    pub fn contains(&self, pc: usize) -> bool {
        self.0.contains(&pc)
    }

    /// Join positive length comparisons after simultaneous edge renaming.
    /// A missing predecessor proof leaves the original checked access.
    pub fn derive(body: &JitBody, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut lengths = BTreeMap::new();
        let mut comparisons = BTreeMap::new();
        let mut incoming = vec![Incoming::default(); body.blocks.len()];
        for block in &body.blocks {
            cancel.check()?;
            for to in block.terminator.successors() {
                cancel.check()?;
                incoming[to].remaining += 1;
            }
            for op in &block.instructions {
                cancel.check()?;
                match *op {
                    JitInstruction::Primitive {
                        kind: InstalledOp::Intrinsic(Intrinsic::Length, dst),
                        args,
                        ..
                    } => {
                        if let &[receiver] = args.deferred_roots(&body.ssa.operands) {
                            lengths.insert(dst, receiver);
                        }
                    }
                    JitInstruction::Numeric {
                        op:
                            ScalarOperation::Compare {
                                domain: ComparisonDomain::U64,
                                condition: Comparison::Lt,
                            },
                        dst,
                        lhs: ScalarOperand::Slot(index),
                        rhs: Some(ScalarOperand::Slot(limit)),
                        ..
                    } => {
                        comparisons.insert(dst, (index, limit));
                    }
                    _ => {}
                }
            }
        }

        let mut edges = Vec::new();
        for (from, block) in body.blocks.iter().enumerate() {
            cancel.check()?;
            if let ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(id),
                yes,
                ..
            } = block.terminator
                && let Some(&(index, limit)) = comparisons.get(&id)
                && let Some(&receiver) = lengths.get(&limit)
            {
                edges.push((from, yes, Guard { receiver, index }));
            }
        }

        // Count each incoming edge once. Both arms of a branch to the
        // same destination count, but only one can carry a proof. Entry
        // has an implicit ABI edge. A cycle cannot prove itself.
        let mut proven = BTreeSet::new();
        while let Some((from, to, guard)) = edges.pop() {
            cancel.check()?;
            if to == 0 {
                continue;
            }
            let block = &body.blocks[to];
            let Some(guard) = guard.rename(body, from, to, cancel)? else {
                continue;
            };
            let state = &mut incoming[to];
            if *state.common.get_or_insert(guard) != guard {
                continue;
            }
            state.remaining -= 1;
            if state.remaining != 0 {
                continue;
            }
            for op in &block.instructions {
                cancel.check()?;
                if let JitInstruction::Array {
                    pc,
                    receiver,
                    index,
                    bounds,
                    ..
                } = *op
                    && bounds != ArrayBounds::InRange
                    && guard == (Guard { receiver, index })
                {
                    proven.insert(pc);
                }
            }
            if let ScalarTerminator::Jump { target, .. } = block.terminator {
                edges.push((to, target, guard));
            }
        }
        Ok(Self(proven))
    }
}

impl Guard {
    fn rename(
        self,
        body: &JitBody,
        from: usize,
        to: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let Some(join) = body.blocks[to].parameters.get(&body.ssa.joins) else {
            return Ok(Some(self));
        };
        let Some(inputs) = join.inputs(from as u32) else {
            return Ok(None);
        };
        let mut next = self;
        for (param, value) in inputs {
            cancel.check()?;
            // A loop can overwrite the very parameter tested last time.
            // Compare against both original IDs, never a partially renamed pair.
            if value == self.receiver {
                next.receiver = param;
            } else if value == self.index {
                next.index = param;
            } else if param == self.receiver || param == self.index {
                return Ok(None);
            }
        }
        Ok(Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_exec::{
        heap::ArrayKind,
        jit::{BlockParams, CallArgs, JitBlock, JitSlot, NativeSsa, Transfer},
    };

    #[test]
    fn every_input_must_check_the_selected_pair() {
        // SSA fragment. On the first edge i0 < a.len(), on the back
        // edge i1 < b.len(). The header selects both array and index.
        let mut params = BlockParams::default();
        let mut joins = Vec::new();
        params.push(&mut joins, &[0, 2], 8, [0, 1]);
        params.push(&mut joins, &[0, 2], 9, [2, 3]);
        let block = |instructions, terminator| JitBlock {
            parameters: BlockParams::default(),
            staged_entry: 0,
            instructions,
            terminator,
        };
        let check = |input, index, dst, yes| {
            let mut args = CallArgs {
                roots: 1,
                deferred: true,
                ..Default::default()
            };
            args.scalars.first = input;
            block(
                vec![
                    JitInstruction::Primitive {
                        pc: dst as usize,
                        kind: InstalledOp::Intrinsic(Intrinsic::Length, dst),
                        args,
                    },
                    JitInstruction::Numeric {
                        pc: dst as usize + 1,
                        op: ScalarOperation::Compare {
                            domain: ComparisonDomain::U64,
                            condition: Comparison::Lt,
                        },
                        dst: dst + 1,
                        lhs: ScalarOperand::Slot(index),
                        rhs: Some(ScalarOperand::Slot(dst)),
                    },
                ],
                ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(dst + 1),
                    yes,
                    no: 3,
                },
            )
        };
        let access = JitInstruction::Array {
            pc: 10,
            bounds: ArrayBounds::Dynamic,
            receiver: 8,
            index: 9,
            kind: ArrayKind::I32,
            transfer: Transfer::ReadScalar(10),
        };
        let mut header = check(1, 3, 6, 2);
        header.parameters = params;
        header.instructions.insert(0, access);
        let mut body = JitBody {
            overflow: Default::default(),
            export_leaf: None,
            scalar_receiver: false,
            slots: vec![],
            refs: Box::default(),
            param_count: 0,
            ref_count: 0,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            ssa: NativeSsa {
                joins: joins.into_boxed_slice(),
                operands: Box::new([0, 1]),
                ..Default::default()
            },
            blocks: vec![
                check(0, 2, 4, 1),
                header,
                block(
                    vec![],
                    ScalarTerminator::Jump {
                        target: 1,
                        poll: Some(11),
                    },
                ),
                block(
                    vec![],
                    ScalarTerminator::Return {
                        pc: 12,
                        value: JitSlot::Empty,
                    },
                ),
            ],
        };
        let cancel = CancellationToken::default();
        let proven = |body: &JitBody| Bounds::derive(body, &cancel).unwrap().contains(10);
        assert!(proven(&body));

        // Testing the old array on the last edge gives no bound on b.
        body.ssa.operands[1] = 8;
        assert!(!proven(&body));
        body.ssa.operands[1] = 1;
        // Both outcomes now reach the backedge, even when i1 == b.len().
        let ScalarTerminator::Branch { no, .. } = &mut body.blocks[1].terminator else {
            unreachable!()
        };
        *no = 2;
        assert!(!proven(&body));
    }
}
