use crate::instruction::Constant;
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    numeric_exec::{NumericConversion, NumericOperation, payload::operation::ScalarOperation},
    operations::{BinaryOp, UnaryOp},
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    scalar::{BuiltinType, IntegerType},
};
use std::cmp::Ordering;

/// Values with no indirect storage or managed roots, including narrow integers.
pub(super) fn is_scalar(ty: ValueType) -> bool {
    matches!(
        ty,
        ValueType::Unit
            | ValueType::Bool
            | ValueType::Char
            | ValueType::I32
            | ValueType::I64
            | ValueType::U64
            | ValueType::F32
            | ValueType::F64
    )
}

/// Copyable, bounded facts. Strings/heap values/floating-point payloads are not
/// copied or interpreted by these portable scalar passes.
#[derive(Clone, Copy)]
pub(super) enum Scalar {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U64(u64),
    Char(char),
}

impl Scalar {
    pub(super) fn from_constant(value: &Constant) -> Option<Self> {
        Some(match value {
            Constant::Unit => Self::Unit,
            Constant::Bool(value) => Self::Bool(*value),
            Constant::I32(value) => Self::I32(*value),
            Constant::I64(value) => Self::I64(*value),
            Constant::U64(value) => Self::U64(*value),
            Constant::Char(value) => Self::Char(*value),
            _ => return None,
        })
    }

    pub(super) fn constant(self) -> Constant {
        match self {
            Self::Unit => Constant::Unit,
            Self::Bool(value) => Constant::Bool(value),
            Self::I32(value) => Constant::I32(value),
            Self::I64(value) => Constant::I64(value),
            Self::U64(value) => Constant::U64(value),
            Self::Char(value) => Constant::Char(value),
        }
    }

    pub(super) fn unary(
        self,
        op: UnaryOp,
        output: BuiltinType,
        overflow: OverflowPolicy,
    ) -> Option<Self> {
        match (op, self) {
            (UnaryOp::Not, Self::Bool(value)) => Some(Self::Bool(!value)),
            (UnaryOp::Neg, _) => {
                let op = ScalarOperation::negation(output)?;
                let result = op.evaluate(self.payload(output)?, 0, overflow).ok()?;
                Self::from_payload(result, output)
            }
            _ => None,
        }
    }

    pub(super) fn binary(
        self,
        op: BinaryOp,
        rhs: Self,
        output: BuiltinType,
        overflow: OverflowPolicy,
    ) -> Option<Self> {
        let op = match op {
            BinaryOp::Numeric(operation) => return self.numeric(operation, Some(rhs), overflow),
            BinaryOp::Add => IntegerBinaryOp::Add,
            BinaryOp::Sub => IntegerBinaryOp::Sub,
            BinaryOp::Mul => IntegerBinaryOp::Mul,
            BinaryOp::Div => IntegerBinaryOp::Div,
            BinaryOp::Rem => IntegerBinaryOp::Rem,
            _ => return self.compare(op, rhs),
        };
        let operation = ScalarOperation::Integer {
            domain: IntegerType::from_builtin(output)?,
            op,
        };
        let result = operation
            .evaluate(self.payload(output)?, rhs.payload(output)?, overflow)
            .ok()?;
        Self::from_payload(result, output)
    }

    fn compare(self, op: BinaryOp, rhs: Self) -> Option<Self> {
        let comparison = match (self, rhs) {
            (Self::Unit, Self::Unit) => Some(Ordering::Equal),
            (Self::Bool(a), Self::Bool(b)) => Some(a.cmp(&b)),
            (Self::I32(a), Self::I32(b)) => Some(a.cmp(&b)),
            (Self::I64(a), Self::I64(b)) => Some(a.cmp(&b)),
            (Self::U64(a), Self::U64(b)) => Some(a.cmp(&b)),
            (Self::Char(a), Self::Char(b)) => Some(a.cmp(&b)),
            _ => None,
        }?;
        Some(Self::Bool(match op {
            BinaryOp::Eq => comparison == Ordering::Equal,
            BinaryOp::NotEq => comparison != Ordering::Equal,
            BinaryOp::Lt => comparison == Ordering::Less,
            BinaryOp::Gt => comparison == Ordering::Greater,
            BinaryOp::Le => comparison != Ordering::Greater,
            BinaryOp::Ge => comparison != Ordering::Less,
            _ => return None,
        }))
    }

    pub(super) fn numeric(
        self,
        operation: NumericOperation,
        rhs: Option<Self>,
        overflow: OverflowPolicy,
    ) -> Option<Self> {
        operation.contract()?;
        let lhs = self.payload(operation.input)?;
        let rhs = match (operation.rhs, rhs) {
            (Some(kind), Some(rhs)) => rhs.payload(kind)?,
            (None, None) => 0,
            _ => return None,
        };
        let op = ScalarOperation::integer(operation.op, operation.input, operation.rhs)?;
        Self::from_payload(op.evaluate(lhs, rhs, overflow).ok()?, operation.input)
    }

    pub(super) fn convert(
        self,
        conversion: NumericConversion,
        overflow: OverflowPolicy,
    ) -> Option<Self> {
        conversion.target.integer_layout()?;
        let op = ScalarOperation::conversion(conversion.source, conversion.target)?;
        let result = op
            .evaluate(self.payload(conversion.source)?, 0, overflow)
            .ok()?;
        Self::from_payload(result, conversion.target)
    }

    // Exec checks the full sign/zero-extended operands and returns a canonical
    // payload. Only the mapping to MIR's three integer carriers belongs here.
    fn payload(self, kind: BuiltinType) -> Option<u64> {
        match (self, builtin_representation(kind)) {
            (Self::I32(value), ValueType::I32) => Some(value as u64),
            (Self::I64(value), ValueType::I64) => Some(value as u64),
            (Self::U64(value), ValueType::U64) => Some(value),
            _ => None,
        }
    }

    fn from_payload(result: u64, kind: BuiltinType) -> Option<Self> {
        match builtin_representation(kind) {
            ValueType::I32 => Some(Self::I32(result as i32)),
            ValueType::I64 => Some(Self::I64(result as i64)),
            ValueType::U64 => Some(Self::U64(result)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_types::integer::IntegerOp;

    #[test]
    fn shift_folding_preserves_the_count_domain_and_negative_trap() {
        let fold = |domain, count| {
            Scalar::I64(1).numeric(
                NumericOperation {
                    op: IntegerOp::Shl,
                    input: BuiltinType::U8,
                    rhs: Some(domain),
                },
                Some(count),
                OverflowPolicy::Checked,
            )
        };
        // Identical low bits, but folding the negative count would erase its fault PC.
        let bits = (1u64 << 63) + 9;
        assert!(matches!(
            fold(BuiltinType::U64, Scalar::U64(bits)),
            Some(Scalar::I64(2))
        ));
        assert!(fold(BuiltinType::I64, Scalar::I64(bits as i64)).is_none());
    }

    #[test]
    fn char_folds_preserve_scalar_order_without_admitting_numeric_operations() {
        let a = Scalar::from_constant(&Constant::Char('\u{d7ff}')).unwrap();
        let b = Scalar::from_constant(&Constant::Char('\u{e000}')).unwrap();
        assert_eq!(a.constant(), Constant::Char('\u{d7ff}'));
        let overflow = OverflowPolicy::Checked;
        for (op, expected) in [
            (BinaryOp::Eq, false),
            (BinaryOp::NotEq, true),
            (BinaryOp::Lt, true),
            (BinaryOp::Le, true),
            (BinaryOp::Gt, false),
            (BinaryOp::Ge, false),
        ] {
            assert_eq!(
                a.binary(op, b, BuiltinType::Bool, overflow)
                    .unwrap()
                    .constant(),
                Constant::Bool(expected)
            );
        }
        for op in [
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::Div,
            BinaryOp::Rem,
        ] {
            assert!(a.binary(op, b, BuiltinType::Char, overflow).is_none());
        }
        for other in [Scalar::I32(0xd7ff), Scalar::I64(0xd7ff)] {
            assert!(
                a.binary(BinaryOp::Eq, other, BuiltinType::Bool, overflow)
                    .is_none()
            );
        }
        assert!(a.unary(UnaryOp::Neg, BuiltinType::Char, overflow).is_none());
        assert!(a.unary(UnaryOp::Not, BuiltinType::Char, overflow).is_none());
        for input in [BuiltinType::Char, BuiltinType::U32] {
            assert!(
                a.numeric(
                    NumericOperation {
                        op: IntegerOp::Add,
                        input,
                        rhs: Some(input),
                    },
                    Some(b),
                    overflow,
                )
                .is_none()
            );
        }
    }
}
