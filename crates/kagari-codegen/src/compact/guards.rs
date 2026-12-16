//! Transfer positive branch facts across all inputs of a checked SSA block.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    jit::{
        ArrayBounds, EnumOp, InstalledOp, Intrinsic, JitBody, JitInstruction, JitSlot,
        NativeEffect, ScalarCondition, ScalarOperand, ScalarTerminator, TagStorage,
    },
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::ScalarOperation,
    },
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};
use std::collections::BTreeMap;

/// Proven operations in a single checked graph. A length supplied by
/// an installed intrinsic is valid only for the current image.
#[derive(Default)]
pub struct Guards(BTreeMap<usize, Proof>);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Proof {
    InRange,
    Fits,
    Selected,
    Branch(VariantBranch),
}

/// Branch immediately consuming the returned variant. Both successors
/// start with an empty outgoing window.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct VariantBranch {
    pub tag: u16,
    /// SSA definition of the boolean test in the caller.
    pub condition: u32,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Limit {
    Constant(u64),
    Length(u32),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Fact {
    Below(Limit),
    Scalar(u16),
    Direct,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Guard {
    subject: u32,
    fact: Fact,
}

#[derive(Clone, Copy, Default)]
struct Incoming {
    remaining: usize,
    common: Option<Guard>,
}

impl Guards {
    /// Whether the original array access at this word needs no bounds branch.
    pub fn in_range(&self, pc: usize) -> bool {
        self.0.get(&pc) == Some(&Proof::InRange)
    }

    /// The exact arithmetic at this word fits its declared domain.
    pub fn fits(&self, pc: usize) -> bool {
        self.0.get(&pc) == Some(&Proof::Fits)
    }

    /// Every incoming edge selected this exact enum payload.
    pub fn selected(&self, pc: usize) -> bool {
        self.0.get(&pc) == Some(&Proof::Selected)
    }

    /// A call followed only by a test of its own immediate result and a
    /// branch on that test. The yes and no edges need no staged arguments.
    pub fn variant_branch(&self, pc: usize) -> Option<VariantBranch> {
        match self.0.get(&pc)? {
            Proof::Branch(branch) => Some(*branch),
            _ => None,
        }
    }

    /// Effect at an original operation after applying its checked guards.
    pub fn effect(&self, op: &JitInstruction) -> NativeEffect {
        if let JitInstruction::Enum {
            pc,
            operation: EnumOp::Scalar { .. } | EnumOp::Direct { .. },
            ..
        } = op
            && self.selected(*pc)
        {
            return NativeEffect::Local;
        }
        op.effect()
    }

    /// Join branch predicates after simultaneous edge renaming.
    /// A missing predecessor proof leaves the original checked access.
    pub fn derive(body: &JitBody, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        for block in &body.blocks {
            cancel.check()?;
            for op in &block.instructions {
                cancel.check()?;
                if matches!(
                    op,
                    JitInstruction::Array { .. }
                        | JitInstruction::Enum {
                            operation: EnumOp::Scalar { .. }
                                | EnumOp::Direct { .. }
                                | EnumOp::Tag {
                                    expected: Some(_),
                                    ..
                                },
                            ..
                        }
                ) {
                    return Self::solve(body, cancel);
                }
            }
        }
        Ok(Self::default())
    }

    fn solve(body: &JitBody, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut limits = BTreeMap::new();
        let mut tests = BTreeMap::new();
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
                    JitInstruction::Constant { dst, bits } => {
                        limits.insert(dst, Limit::Constant(bits));
                    }
                    JitInstruction::Primitive {
                        kind: InstalledOp::Intrinsic(Intrinsic::Length, dst),
                        args,
                        ..
                    } => {
                        if let &[receiver] = args.deferred_roots(&body.ssa.operands) {
                            limits.insert(dst, Limit::Length(receiver));
                        }
                    }
                    JitInstruction::Numeric {
                        op: ScalarOperation::Compare { .. },
                        dst,
                        ..
                    }
                    | JitInstruction::Enum {
                        operation: EnumOp::Tag { .. },
                        dst,
                        ..
                    } => {
                        tests.insert(dst, op);
                    }
                    _ => {}
                }
            }
        }

        let mut proven = Self::default();
        let mut edges = Vec::new();
        for (from, block) in body.blocks.iter().enumerate() {
            cancel.check()?;
            if let ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(id),
                yes,
                no,
            } = block.terminator
                && let Some(test) = tests.get(&id)
                && let Some(guard) = Guard::positive(test, &limits)
            {
                if let Fact::Scalar(tag) = guard.fact
                    && let [
                        ..,
                        JitInstruction::Direct(site),
                        JitInstruction::Enum { dst, .. },
                    ] = block.instructions.as_slice()
                    && *dst == id
                    && site.result == JitSlot::Root(guard.subject)
                    && body.blocks[yes].staged_entry == 0
                    && body.blocks[no].staged_entry == 0
                {
                    proven
                        .0
                        .insert(site.pc, Proof::Branch(VariantBranch { tag, condition: id }));
                }
                edges.push((from, yes, guard));
            }
        }

        // Count each incoming edge once. Both arms of a branch to the
        // same destination count, but only one can carry a proof. Entry
        // has an implicit ABI edge. A cycle cannot prove itself.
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
                proven.record(guard, op, &limits);
            }
            if let ScalarTerminator::Jump { target, .. } = block.terminator {
                edges.push((to, target, guard));
            }
        }
        Ok(proven)
    }

    fn record(&mut self, guard: Guard, op: &JitInstruction, limits: &BTreeMap<u32, Limit>) {
        match *op {
            JitInstruction::Array {
                pc,
                receiver,
                index,
                bounds,
                ..
            } if guard.subject == index
                && let Fact::Below(limit) = guard.fact
                && limit.covers(receiver, bounds) =>
            {
                self.0.insert(pc, Proof::InRange);
            }
            JitInstruction::Numeric {
                pc,
                op:
                    ScalarOperation::Integer {
                        domain: IntegerType::U64,
                        op: IntegerBinaryOp::Add,
                    },
                lhs: ScalarOperand::Slot(lhs),
                rhs: Some(rhs),
                ..
            } if lhs == guard.subject
                && let Fact::Below(limit) = guard.fact
                && let Some(Limit::Constant(step)) = resolve(rhs, limits)
                && limit.permits_add(step) =>
            {
                self.0.insert(pc, Proof::Fits);
            }
            JitInstruction::Enum { pc, operation, .. } if guard.selects(operation) => {
                self.0.insert(pc, Proof::Selected);
            }
            _ => {}
        }
    }
}

fn resolve(value: ScalarOperand, limits: &BTreeMap<u32, Limit>) -> Option<Limit> {
    match value {
        ScalarOperand::Immediate(n) => Some(Limit::Constant(u64::try_from(n).ok()?)),
        ScalarOperand::Slot(id) => limits.get(&id).copied(),
    }
}

impl Limit {
    fn covers(self, receiver: u32, bounds: ArrayBounds) -> bool {
        match (self, bounds) {
            (_, ArrayBounds::InRange) => false,
            (Self::Length(id), _) => receiver == id,
            (Self::Constant(n), ArrayBounds::Exact(count)) => n <= u64::from(count),
            (Self::Constant(_), ArrayBounds::Dynamic) => false,
        }
    }

    // Only the successful comparison refines this particular index.
    // No recurrence, progress or non-wrapping backedge is assumed.
    fn permits_add(self, step: u64) -> bool {
        let exclusive = match self {
            Self::Constant(n) => n,
            Self::Length(_) => u64::from(u32::MAX),
        };
        exclusive.saturating_sub(1).checked_add(step).is_some()
    }
}

impl Guard {
    fn positive(test: &JitInstruction, limits: &BTreeMap<u32, Limit>) -> Option<Self> {
        match *test {
            JitInstruction::Numeric {
                op:
                    ScalarOperation::Compare {
                        domain: ComparisonDomain::U64,
                        condition: Comparison::Lt,
                    },
                lhs: ScalarOperand::Slot(subject),
                rhs: Some(limit),
                ..
            } => Some(Self {
                subject,
                fact: Fact::Below(resolve(limit, limits)?),
            }),
            JitInstruction::Enum {
                operation:
                    EnumOp::Tag {
                        receiver,
                        storage,
                        expected: Some(tag),
                    },
                ..
            } => {
                let fact = match storage {
                    TagStorage::Immediate => Fact::Scalar(tag),
                    // Only one variant carries the forwarded reference.
                    TagStorage::Direct(payload) if tag == payload => Fact::Direct,
                    _ => return None,
                };
                Some(Self {
                    subject: receiver,
                    fact,
                })
            }
            _ => None,
        }
    }

    fn selects(self, op: EnumOp) -> bool {
        match op {
            EnumOp::Scalar { receiver, tag } => {
                self.subject == receiver && self.fact == Fact::Scalar(tag)
            }
            EnumOp::Direct { receiver } => self.subject == receiver && self.fact == Fact::Direct,
            _ => false,
        }
    }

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
            if self.fact == Fact::Below(Limit::Length(value)) {
                next.fact = Fact::Below(Limit::Length(param));
            } else if value == self.subject {
                next.subject = param;
            } else if self.fact == Fact::Below(Limit::Length(param)) || param == self.subject {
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
        jit::{BlockParams, CallArgs, JitBlock, JitSlot, JumpKind, NativeSsa, Transfer},
    };

    fn guarded_loop() -> JitBody {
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
        JitBody {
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
                        kind: JumpKind::BackEdge(11),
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
        }
    }

    #[test]
    fn a_selected_payload_must_follow_the_tested_value_on_every_edge() {
        let mut body = guarded_loop();
        let cancel = CancellationToken::default();
        let tag = |receiver, dst, storage, expected| JitInstruction::Enum {
            pc: dst as usize,
            dst,
            operation: EnumOp::Tag {
                receiver,
                storage,
                expected: Some(expected),
            },
        };
        let read = |operation| JitInstruction::Enum {
            pc: 10,
            dst: 10,
            operation,
        };
        body.blocks[0].instructions = vec![tag(0, 5, TagStorage::Immediate, 0)];
        body.blocks[1].instructions = vec![
            read(EnumOp::Scalar {
                receiver: 8,
                tag: 0,
            }),
            tag(1, 7, TagStorage::Immediate, 0),
        ];
        let effect = |body: &JitBody| {
            Guards::derive(body, &cancel)
                .unwrap()
                .effect(&body.blocks[1].instructions[0])
        };
        assert_eq!(effect(&body), NativeEffect::Local);
        body.blocks[1].instructions[1] = tag(8, 7, TagStorage::Immediate, 0);
        assert_eq!(effect(&body), NativeEffect::Runtime);
        body.blocks[1].instructions[1] = tag(1, 7, TagStorage::Immediate, 1);
        assert_eq!(effect(&body), NativeEffect::Runtime);

        // Matching an empty variant cannot authorize a reference load.
        let storage = TagStorage::Direct(1);
        body.blocks[1].instructions =
            vec![read(EnumOp::Direct { receiver: 8 }), tag(1, 7, storage, 0)];
        body.blocks[0].instructions[0] = tag(0, 5, storage, 0);
        assert_eq!(effect(&body), NativeEffect::Runtime);
        body.blocks[0].instructions[0] = tag(0, 5, storage, 1);
        body.blocks[1].instructions[1] = tag(1, 7, storage, 1);
        assert_eq!(effect(&body), NativeEffect::Local);
    }

    #[test]
    fn every_input_must_check_the_selected_pair() {
        let mut body = guarded_loop();
        let cancel = CancellationToken::default();
        let proven = |body: &JitBody| Guards::derive(body, &cancel).unwrap().in_range(10);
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

    #[test]
    fn a_literal_limit_bounds_the_access_and_the_step_independently() {
        let mut body = guarded_loop();
        let cancel = CancellationToken::default();
        // Both incoming comparisons use four. Even a very large step
        // can fit, but the array must still contain index three.
        body.blocks[0].instructions[0] = JitInstruction::Constant { dst: 4, bits: 4 };
        let header = &mut body.blocks[1].instructions;
        header[1] = JitInstruction::Constant { dst: 6, bits: 4 };
        let set_extent = |body: &mut JitBody, count| {
            let JitInstruction::Array { bounds, .. } = &mut body.blocks[1].instructions[0] else {
                unreachable!()
            };
            *bounds = ArrayBounds::Exact(count);
        };
        header.extend([
            JitInstruction::Constant {
                dst: 11,
                bits: u64::MAX - 3,
            },
            JitInstruction::Numeric {
                pc: 13,
                op: ScalarOperation::Integer {
                    domain: IntegerType::U64,
                    op: IntegerBinaryOp::Add,
                },
                dst: 12,
                lhs: ScalarOperand::Slot(9),
                rhs: Some(ScalarOperand::Slot(11)),
            },
        ]);
        set_extent(&mut body, 3);
        let narrow = Guards::derive(&body, &cancel).unwrap();
        assert!(!narrow.in_range(10));
        assert!(narrow.fits(13));

        set_extent(&mut body, 4);
        body.blocks[1].instructions[3] = JitInstruction::Constant {
            dst: 11,
            bits: u64::MAX - 2,
        };
        let wide = Guards::derive(&body, &cancel).unwrap();
        assert!(wide.in_range(10));
        assert!(!wide.fits(13));
    }
}
