//! Admission of supported scalar operation/domain combinations.
use crate::numeric_exec::payload::{
    ScalarBinaryOp,
    comparison::{Comparison, ComparisonDomain},
    operation::{FloatType, ScalarOperation, ShiftKind},
};
use kagari_types::{
    integer::IntegerOp,
    scalar::{BuiltinType, IntegerType},
};

impl ScalarOperation {
    pub fn binary(op: ScalarBinaryOp, input: BuiltinType) -> Option<Self> {
        let condition = match op {
            ScalarBinaryOp::Eq => Some(Comparison::Eq),
            ScalarBinaryOp::NotEq => Some(Comparison::NotEq),
            ScalarBinaryOp::Lt => Some(Comparison::Lt),
            ScalarBinaryOp::Le => Some(Comparison::Le),
            ScalarBinaryOp::Gt => Some(Comparison::Gt),
            ScalarBinaryOp::Ge => Some(Comparison::Ge),
            _ => None,
        };
        if let Some(condition) = condition {
            let domain = match input {
                BuiltinType::I32 => ComparisonDomain::I32,
                BuiltinType::I64 => ComparisonDomain::I64,
                BuiltinType::U64 => ComparisonDomain::U64,
                BuiltinType::F32 => ComparisonDomain::F32,
                BuiltinType::F64 => ComparisonDomain::F64,
                BuiltinType::Char => ComparisonDomain::Char,
                BuiltinType::Bool | BuiltinType::Unit
                    if matches!(condition, Comparison::Eq | Comparison::NotEq) =>
                {
                    ComparisonDomain::Scalar
                }
                _ => return None,
            };
            return Some(Self::Compare { domain, condition });
        }
        if matches!(
            input,
            BuiltinType::I32 | BuiltinType::I64 | BuiltinType::U64
        ) {
            let op = match op {
                ScalarBinaryOp::Add => IntegerOp::Add,
                ScalarBinaryOp::Sub => IntegerOp::Sub,
                ScalarBinaryOp::Mul => IntegerOp::Mul,
                ScalarBinaryOp::Div => IntegerOp::Div,
                ScalarBinaryOp::Rem => IntegerOp::Rem,
                _ => return None,
            };
            return Self::integer(op, input, Some(input));
        }
        let domain = FloatType::from_builtin(input)?;
        Some(match op {
            ScalarBinaryOp::Add => Self::FloatAdd(domain),
            ScalarBinaryOp::Sub => Self::FloatSub(domain),
            ScalarBinaryOp::Mul => Self::FloatMul(domain),
            ScalarBinaryOp::Div => Self::FloatDiv(domain),
            ScalarBinaryOp::Rem => Self::FloatRem(domain),
            _ => return None,
        })
    }

    pub fn integer(op: IntegerOp, input: BuiltinType, rhs: Option<BuiltinType>) -> Option<Self> {
        let domain = IntegerType::from_builtin(input)?;
        Some(match op {
            IntegerOp::Shl | IntegerOp::Shr => Self::Shift {
                kind: if op == IntegerOp::Shl {
                    ShiftKind::Left(domain)
                } else {
                    ShiftKind::Right(domain)
                },
                count_domain: IntegerType::from_builtin(rhs?)?,
            },
            IntegerOp::BitNot => Self::BitNot(domain),
            IntegerOp::BitAnd => Self::BitAnd(domain),
            IntegerOp::BitOr => Self::BitOr(domain),
            IntegerOp::BitXor => Self::BitXor(domain),
            _ => Self::Integer {
                domain,
                op: op.arithmetic()?,
            },
        })
    }

    pub fn negation(input: BuiltinType) -> Option<Self> {
        if let Some(domain) = IntegerType::from_builtin(input) {
            return domain.layout().1.then_some(Self::IntegerNeg(domain));
        }
        FloatType::from_builtin(input).map(Self::FloatNeg)
    }

    pub fn conversion(source: BuiltinType, target: BuiltinType) -> Option<Self> {
        if let Some(source) = IntegerType::from_builtin(source) {
            return Some(if let Some(target) = IntegerType::from_builtin(target) {
                Self::IntegerConvert { source, target }
            } else {
                Self::IntegerToFloat {
                    source,
                    target: FloatType::from_builtin(target)?,
                }
            });
        }
        if let Some(source) = FloatType::from_builtin(source) {
            return Some(if let Some(target) = IntegerType::from_builtin(target) {
                Self::FloatToInteger { source, target }
            } else {
                Self::FloatConvert {
                    source,
                    target: FloatType::from_builtin(target)?,
                }
            });
        }
        (source == BuiltinType::Bool)
            .then(|| IntegerType::from_builtin(target).map(|target| Self::BoolToInteger { target }))
            .flatten()
    }
}
