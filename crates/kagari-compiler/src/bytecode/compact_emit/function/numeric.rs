use super::Lowering;
use crate::bytecode::compact_emit::{EmitError, slots::Slot};
use kagari_base::span::Span;
use kagari_bytecode::compact::{
    program::SlotType,
    word::{
        Opcode, Operands,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::{
    numeric_exec::NumericOperation,
    operations::{BinaryOp, UnaryOp, object_identity_type},
};
use kagari_mir::instruction::MirValue;
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};

impl Lowering<'_, '_> {
    pub(super) fn binary(
        &mut self,
        dst: MirValue,
        op: BinaryOp,
        lhs: MirValue,
        rhs: MirValue,
        span: Span,
    ) -> Result<(), EmitError> {
        if matches!(op, BinaryOp::IdentityEq | BinaryOp::IdentityNotEq) {
            let [dst, lhs, rhs] = [dst, lhs, rhs].map(|value| self.slots.value(value));
            if self.builtin(dst) != Some(BuiltinType::Bool)
                || ![lhs, rhs].into_iter().all(|slot| {
                    matches!(self.slots.ty(slot), SlotType::Value(ty) if object_identity_type(ty))
                })
            {
                return Err(self.unsupported(span, "object identity slot types"));
            }
            let opcode = if op == BinaryOp::IdentityEq {
                Opcode::IdentityEq
            } else {
                Opcode::IdentityNotEq
            };
            return self.asm.op(
                opcode,
                Operands::Abc {
                    a: dst.index,
                    b: lhs.index,
                    c: rhs.index,
                },
                span,
            );
        }
        if matches!(op, BinaryOp::Eq | BinaryOp::NotEq) {
            let [dst, lhs, rhs] = [dst, lhs, rhs].map(|value| self.slots.value(value));
            if self.builtin(lhs) == Some(BuiltinType::String)
                && self.builtin(rhs) == Some(BuiltinType::String)
                && self.builtin(dst) == Some(BuiltinType::Bool)
            {
                let opcode = if op == BinaryOp::Eq {
                    Opcode::StringEq
                } else {
                    Opcode::StringNotEq
                };
                return self.asm.op(
                    opcode,
                    Operands::Abc {
                        a: dst.index,
                        b: lhs.index,
                        c: rhs.index,
                    },
                    span,
                );
            }
        }
        let (op, input, right) = match op {
            BinaryOp::Numeric(operation) => (
                NumericBinaryOp::from_integer(operation.op),
                Some(operation.input),
                operation.rhs,
            ),
            op => (
                NumericBinaryOp::from_binary(op),
                self.builtin(self.slots.value(lhs)),
                self.builtin(self.slots.value(rhs)),
            ),
        };
        let (Some(op), Some(input), Some(right)) = (op, input, right) else {
            return Err(self.unsupported(span, "non-scalar or unsupported binary operator"));
        };
        self.numeric(
            dst,
            lhs,
            Some(rhs),
            NumericOp::Binary {
                op,
                input,
                rhs: right,
            },
            span,
        )
    }

    pub(super) fn unary(
        &mut self,
        dst: MirValue,
        op: UnaryOp,
        operand: MirValue,
        span: Span,
    ) -> Result<(), EmitError> {
        let op = match op {
            UnaryOp::Not => NumericOp::Not,
            UnaryOp::Neg => NumericOp::Neg(
                self.builtin(self.slots.value(operand))
                    .ok_or_else(|| self.unsupported(span, "non-scalar negation"))?,
            ),
        };
        self.numeric(dst, operand, None, op, span)
    }

    pub(super) fn bit_not(
        &mut self,
        dst: MirValue,
        operand: MirValue,
        operation: NumericOperation,
        span: Span,
    ) -> Result<(), EmitError> {
        if operation.op != IntegerOp::BitNot || operation.rhs.is_some() {
            return Err(self.unsupported(span, "numeric unary contract"));
        }
        self.numeric(dst, operand, None, NumericOp::BitNot(operation.input), span)
    }

    pub(super) fn numeric(
        &mut self,
        dst: MirValue,
        lhs: MirValue,
        rhs: Option<MirValue>,
        op: NumericOp,
        span: Span,
    ) -> Result<(), EmitError> {
        let contract = op
            .contract()
            .ok_or_else(|| self.unsupported(span, "numeric operation contract"))?;
        let (dst, lhs, rhs) = (
            self.slots.value(dst),
            self.slots.value(lhs),
            rhs.map(|value| self.slots.value(value)),
        );
        if self.builtin(dst) != Some(contract.output)
            || self.builtin(lhs) != Some(contract.input)
            || rhs.map(|slot| self.builtin(slot)) != contract.rhs.map(Some)
        {
            return Err(self.unsupported(span, "numeric operation exact slot types"));
        }
        if let (NumericOp::Binary { op, input, .. }, Some(rhs)) = (op, rhs)
            && let Some((opcode, swap)) = specialized(op, input)
        {
            let (lhs, rhs) = if swap { (rhs, lhs) } else { (lhs, rhs) };
            return self.asm.op(
                opcode,
                Operands::Abc {
                    a: dst.index,
                    b: lhs.index,
                    c: rhs.index,
                },
                span,
            );
        }
        self.asm.op(
            op.opcode(),
            Operands::Numeric {
                dst: dst.index,
                lhs: lhs.index,
                rhs: rhs.map(|slot| slot.index),
                op,
            },
            span,
        )
    }

    fn builtin(&self, slot: Slot) -> Option<BuiltinType> {
        let SlotType::Value(ty) = self.slots.ty(slot) else {
            return None;
        };
        match ty.kind() {
            TyKind::Builtin(ty) => Some(*ty),
            _ => None,
        }
    }
}

fn specialized(op: NumericBinaryOp, input: BuiltinType) -> Option<(Opcode, bool)> {
    use BuiltinType::{I32, I64};
    use NumericBinaryOp::{Add, Eq, Gt, Lt, Mul, Sub};
    let opcode = match (input, op) {
        (I32, Add) => Opcode::AddI32,
        (I32, Sub) => Opcode::SubI32,
        (I32, Mul) => Opcode::MulI32,
        (I64, Add) => Opcode::AddI64,
        (I64, Sub) => Opcode::SubI64,
        (I32, Eq) => Opcode::EqI32,
        (I32, Lt | Gt) => Opcode::LtI32,
        (I64, Lt | Gt) => Opcode::LtI64,
        _ => return None,
    };
    Some((opcode, op == Gt))
}
