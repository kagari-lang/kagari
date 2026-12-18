//! Transfers use the successful result of checked operations, and the
//! exact edge on which a comparison was taken. No speculative effects.
use super::{ArrayBounds, DivProof, Interval, Solver, Tag, state::State};
use kagari_exec::{
    abi::representation::ValueType,
    jit::{
        EnumOp, FieldShape, InstalledOp, Intrinsic, JitInstruction as Op, ScalarCondition,
        ScalarOperand as Operand, ScalarTerminator as Term, TagStorage, Transfer,
    },
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::ScalarOperation as Scalar,
    },
    operations::LoopPredicate,
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp as Binary, OverflowPolicy},
    scalar::IntegerType,
};

impl Solver<'_> {
    fn slot(&self, id: u32) -> Option<ValueType> {
        self.body.value_type(id)
    }

    pub(super) fn loop_type(&self, id: u32) -> IntegerType {
        if self.slot(id) == Some(ValueType::I64) {
            IntegerType::I64
        } else {
            IntegerType::I32
        }
    }

    fn input(&self, state: &State, src: Operand) -> Interval {
        match src {
            Operand::Immediate(n) => Interval::exact(n.into()),
            Operand::Slot(id) => state.span(self.id(id)),
        }
    }

    fn binary_input(&self, state: &State, src: Operand, ty: IntegerType) -> Interval {
        let r = self.input(state, src);
        let domain = Interval::domain(ty);
        if let Some(x) = r.single() {
            if ty.layout().1 && x > i128::from(i64::MAX) {
                return Interval::exact(x as i64 as i128).restrict(domain);
            }
            if !ty.layout().1 && x < 0 {
                return Interval::exact(x as u64 as i128).restrict(domain);
            }
        }
        r.restrict(domain)
    }

    pub(super) fn binary(
        &self,
        state: &mut State,
        dst: u32,
        ty: IntegerType,
        op: Binary,
        [left, right]: [Operand; 2],
    ) -> bool {
        let domain = Interval::domain(ty);
        let x = self.binary_input(state, left, ty);
        let y = self.binary_input(state, right, ty);
        state.forget(dst);
        if op == Binary::Rem {
            state.restrict(dst, x.remainder(y));
            return false;
        }
        let Some(mut math) = x.arithmetic(op, y) else {
            return false;
        };
        if let (Binary::Sub, Operand::Slot(a), Operand::Slot(b)) = (op, left, right) {
            math.hi = math.hi.min(state.difference(self.id(a), self.id(b)));
            math.lo = math.lo.max(-state.difference(self.id(b), self.id(a)));
        }
        let fits = math.inside(domain);
        state.restrict(dst, math.result(domain, self.body.overflow));
        if fits || self.body.overflow == OverflowPolicy::Checked {
            let relation = match (op, left, right) {
                (Binary::Add, Operand::Slot(a), _) if y.single().is_some() => Some((a, y.lo)),
                (Binary::Add, _, Operand::Slot(b)) if x.single().is_some() => Some((b, x.lo)),
                (Binary::Sub, Operand::Slot(a), _) if y.single().is_some() => Some((a, -y.lo)),
                _ => None,
            };
            if let Some((src, k)) = relation {
                state.equal(dst, self.id(src), k);
            }
        }
        fits
    }

    fn convert(
        &self,
        state: &mut State,
        dst: u32,
        src: Operand,
        from: IntegerType,
        to: IntegerType,
    ) {
        let input = self.binary_input(state, src, from);
        let target = Interval::domain(to);
        if input.inside(target) {
            state.restrict(dst, input);
            if let Operand::Slot(id) = src {
                state.equal(dst, self.id(id), 0);
            }
        } else {
            state.restrict(dst, target);
            // Negative signed values become large nonnegative counts.
            // The reverse inequality would be wrong for a negative source.
            if !to.layout().1
                && input.hi <= target.hi
                && let Operand::Slot(id) = src
            {
                state.assume(self.id(id), dst, 0);
            }
        }
    }

    pub(super) fn transfer(&mut self, op: &Op, state: &mut State, record: bool) {
        if let Some((root, length)) = op.array_length().or(match *op {
            Op::BindArrayLength { root, length } => Some((root, length)),
            _ => None,
        }) {
            let count = self.input(state, length).restrict(Interval::LENGTH);
            state.restrict(root, count);
            if let Operand::Slot(src) = length {
                state.equal(root, self.id(src), 0);
            }
        }
        match *op {
            Op::Constant { dst, bits } => {
                let n = if matches!(self.slot(dst), Some(ValueType::I32 | ValueType::I64)) {
                    i128::from(bits as i64)
                } else {
                    i128::from(bits)
                };
                state.restrict(dst, Interval::exact(n));
            }
            Op::Numeric {
                pc,
                dst,
                op,
                lhs,
                rhs,
                fits,
            } => {
                let safe = match (op, rhs) {
                    (Scalar::Integer { domain, op }, Some(b)) => {
                        if record && matches!(op, Binary::Div | Binary::Rem) {
                            let bounds = Interval::domain(domain);
                            let x = self.binary_input(state, lhs, domain);
                            let y = self.binary_input(state, b, domain);
                            let signed = domain.layout().1;
                            self.proofs.record_division(
                                pc,
                                DivProof {
                                    nonzero: y.lo > 0 || y.hi < 0,
                                    no_overflow: !signed
                                        || x.lo > bounds.lo
                                        || y.lo > -1
                                        || y.hi < -1,
                                    unsigned: signed && x.lo >= 0 && y.lo > 0,
                                },
                            );
                        }
                        self.binary(state, dst, domain, op, [lhs, b])
                    }
                    (Scalar::IntegerNeg(ty), _) => {
                        self.binary(state, dst, ty, Binary::Sub, [Operand::Immediate(0), lhs])
                    }
                    (Scalar::IntegerConvert { source, target }, _) => {
                        self.convert(state, dst, lhs, source, target);
                        return;
                    }
                    (Scalar::BitAnd(ty), Some(b)) => {
                        let x = self.binary_input(state, lhs, ty);
                        let y = self.binary_input(state, b, ty);
                        if let Some(hi) =
                            [x, y].into_iter().filter(|r| r.lo >= 0).map(|r| r.hi).min()
                        {
                            state.restrict(dst, Interval { lo: 0, hi });
                        }
                        return;
                    }
                    (Scalar::BoolToInteger { .. }, _) => {
                        state.restrict(dst, Interval { lo: 0, hi: 1 });
                        return;
                    }
                    _ => return,
                };
                if record {
                    self.proofs.checked(pc, fits || safe);
                }
            }
            Op::Primitive {
                kind: InstalledOp::Intrinsic(Intrinsic::Length, dst),
                args,
                ..
            } => {
                state.restrict(dst, Interval::LENGTH);
                if let &[owner] = args.deferred_roots(&self.body.ssa.operands) {
                    let owner = self.id(owner);
                    state.restrict(owner, Interval::LENGTH);
                    state.equal(dst, owner, 0);
                }
            }
            Op::Primitive { pc, kind, args } if kind.indexed() => {
                let inputs = &self.body.ssa.operands;
                if let Some(&owner) = args.deferred_roots(inputs).first()
                    && args.scalars.count != 0
                    && let Some(&index) = inputs.get(args.scalars.first as usize)
                {
                    self.indexed(pc, state, owner, index, record);
                } else if record {
                    self.proofs.access(pc, ArrayBounds::Dynamic);
                }
            }
            Op::Array {
                pc,
                receiver,
                index,
                ..
            } => self.indexed(pc, state, receiver, index, record),
            Op::Enum { pc, operation, .. } if record => {
                let (id, tag) = match operation {
                    EnumOp::Scalar { receiver, tag }
                    | EnumOp::Nested { receiver, tag, .. }
                    | EnumOp::PairPayload { receiver, tag, .. }
                    | EnumOp::GroupRoot { receiver, tag, .. } => (receiver, Tag::Scalar(tag)),
                    EnumOp::Direct { receiver } => (receiver, Tag::Direct),
                    _ => return,
                };
                self.proofs.payload(pc, state.tag(self.id(id)) == Some(tag));
            }
            Op::Field {
                pc,
                receiver,
                layout,
                transfer: transfer @ (Transfer::ReadRoot(_) | Transfer::ReadScalar(_)),
                ..
            } if record && let FieldShape::Variant(tag) = layout.shape => {
                self.proofs.payload(
                    pc,
                    layout.word(transfer).is_some()
                        && state.tag(self.id(receiver)) == Some(Tag::Header(tag)),
                );
            }
            _ => {}
        }
    }

    fn indexed(&mut self, pc: usize, state: &mut State, owner: u32, index: u32, record: bool) {
        let x = self.id(index);
        let y = self.id(owner);
        let size = state.span(y).restrict(Interval::LENGTH);
        let span = state.span(x);
        if record {
            let bounds = if span.lo >= 0 && (span.hi < size.lo || state.difference(x, y) < 0) {
                ArrayBounds::InRange
            } else if let Some(n) = size.single().and_then(|n| u16::try_from(n).ok()) {
                ArrayBounds::Exact(n)
            } else {
                ArrayBounds::Dynamic
            };
            self.proofs.access(pc, bounds);
        }
        // A succeeding indexed access proves `0 <= index < owner.len()` for
        // dominated accesses to the same fixed-length array or buffer.
        if size.hi > 0 {
            state.restrict(
                y,
                Interval {
                    lo: size.lo.max(1),
                    hi: size.hi,
                },
            );
            state.restrict(
                x,
                Interval {
                    lo: 0,
                    hi: size.hi - 1,
                },
            );
            state.assume(x, y, -1);
        }
    }

    pub(super) fn refine(&self, term: &Term, arm: usize, state: &mut State) {
        let taken = arm == 0;
        match *term {
            Term::ForLoop {
                predicate,
                index,
                next,
                limit,
                ..
            } => {
                let cmp = match predicate {
                    LoopPredicate::Less => Comparison::Lt,
                    LoopPredicate::NotEqual => Comparison::NotEq,
                };
                self.compare(
                    state,
                    self.loop_type(index),
                    cmp,
                    [Operand::Slot(next), Operand::Slot(limit)],
                    taken,
                );
            }
            Term::Select(ref table) if taken => {
                if let (Some(&lo), Some(&hi)) =
                    (table.values.iter().min(), table.values.iter().max())
                {
                    for v in table.dst {
                        state.restrict(
                            v,
                            Interval {
                                lo: lo.into(),
                                hi: hi.into(),
                            },
                        );
                    }
                }
            }
            Term::Branch { condition, .. } => match condition {
                ScalarCondition::LessI32 { lhs, rhs } => self.compare(
                    state,
                    IntegerType::I32,
                    Comparison::Lt,
                    [Operand::Slot(lhs), rhs],
                    taken,
                ),
                ScalarCondition::EqualI32 { lhs, rhs } => self.compare(
                    state,
                    IntegerType::I32,
                    Comparison::Eq,
                    [Operand::Slot(lhs), Operand::Slot(rhs)],
                    taken,
                ),
                ScalarCondition::Truthy(id) => match self.tests.get(&self.id(id)).copied() {
                    Some(&Op::Numeric {
                        op: Scalar::Compare { domain, condition },
                        lhs,
                        rhs: Some(rhs),
                        ..
                    }) => {
                        let ty = match domain {
                            ComparisonDomain::I32 => IntegerType::I32,
                            ComparisonDomain::I64 => IntegerType::I64,
                            ComparisonDomain::U64 => IntegerType::U64,
                            _ => return,
                        };
                        self.compare(state, ty, condition, [lhs, rhs], taken);
                    }
                    Some(&Op::Enum {
                        operation:
                            EnumOp::Tag {
                                receiver,
                                storage,
                                expected: Some(tag),
                            },
                        ..
                    }) if taken => {
                        let proof = match storage {
                            TagStorage::Immediate => Tag::Scalar(tag),
                            TagStorage::Header => Tag::Header(tag),
                            TagStorage::Direct(active) if active == tag => Tag::Direct,
                            _ => return,
                        };
                        state.select(self.id(receiver), proof);
                    }
                    Some(&Op::Enum {
                        operation:
                            EnumOp::PairTag {
                                receiver,
                                expected: Some(tag),
                                binary,
                            },
                        ..
                    }) if taken || binary && tag <= 1 => {
                        state.select(
                            self.id(receiver),
                            Tag::Scalar(if taken { tag } else { tag ^ 1 }),
                        );
                    }
                    _ => {}
                },
            },
            _ => {}
        }
    }

    fn compare(
        &self,
        state: &mut State,
        ty: IntegerType,
        condition: Comparison,
        [a, b]: [Operand; 2],
        yes: bool,
    ) {
        let (left, right, k) = match (condition, yes) {
            (Comparison::Eq, true) | (Comparison::NotEq, false) => {
                self.compare(state, ty, Comparison::Le, [a, b], true);
                self.compare(state, ty, Comparison::Le, [b, a], true);
                return;
            }
            (Comparison::Lt, true) | (Comparison::Ge, false) => (a, b, -1),
            (Comparison::Gt, true) | (Comparison::Le, false) => (b, a, -1),
            (Comparison::Le, true) | (Comparison::Gt, false) => (a, b, 0),
            (Comparison::Ge, true) | (Comparison::Lt, false) => (b, a, 0),
            _ => return,
        };
        let l = self.binary_input(state, left, ty);
        let r = self.binary_input(state, right, ty);
        if let Operand::Slot(x) = left {
            state.restrict(
                self.id(x),
                Interval {
                    lo: l.lo,
                    hi: l.hi.min(r.hi + k).max(l.lo),
                },
            );
        }
        if let Operand::Slot(y) = right {
            state.restrict(
                self.id(y),
                Interval {
                    lo: r.lo.max(l.lo - k).min(r.hi),
                    hi: r.hi,
                },
            );
        }
        if let (Operand::Slot(x), Operand::Slot(y)) = (left, right) {
            state.assume(self.id(x), self.id(y), k);
        }
    }
}
