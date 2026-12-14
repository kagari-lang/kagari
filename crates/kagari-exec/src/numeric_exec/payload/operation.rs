//! Admitted scalar operations with independent domains kept as data.
use crate::numeric_exec::payload::{
    comparison::{Comparison, ComparisonDomain},
    integer,
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    numeric::float_to_integer,
    scalar::{BuiltinType, IntegerType, error::ScalarError},
};

mod select;

/// Floating representation selected before execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatType {
    F32,
    F64,
}

impl FloatType {
    pub fn from_builtin(ty: BuiltinType) -> Option<Self> {
        match ty {
            BuiltinType::F32 => Some(Self::F32),
            BuiltinType::F64 => Some(Self::F64),
            _ => None,
        }
    }

    pub fn builtin_type(self) -> BuiltinType {
        match self {
            Self::F32 => BuiltinType::F32,
            Self::F64 => BuiltinType::F64,
        }
    }
}

/// Left shift domain and direction; the count has an independent integer domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftKind {
    Left(IntegerType),
    Right(IntegerType),
}

impl ShiftKind {
    #[inline]
    pub fn domain(self) -> IntegerType {
        match self {
            Self::Left(domain) | Self::Right(domain) => domain,
        }
    }
}

/// Scalar semantics selected from verified executable contracts.
/// Shape and physical locations belong to runtime preparation, not this owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarOperation {
    Integer {
        domain: IntegerType,
        op: IntegerBinaryOp,
    },
    BitAnd(IntegerType),
    BitOr(IntegerType),
    BitXor(IntegerType),
    BitNot(IntegerType),
    FloatAdd(FloatType),
    FloatSub(FloatType),
    FloatMul(FloatType),
    FloatDiv(FloatType),
    FloatRem(FloatType),
    Shift {
        kind: ShiftKind,
        count_domain: IntegerType,
    },
    Compare {
        domain: ComparisonDomain,
        condition: Comparison,
    },
    IntegerConvert {
        source: IntegerType,
        target: IntegerType,
    },
    IntegerToFloat {
        source: IntegerType,
        target: FloatType,
    },
    FloatToInteger {
        source: FloatType,
        target: IntegerType,
    },
    FloatConvert {
        source: FloatType,
        target: FloatType,
    },
    BoolToInteger {
        target: IntegerType,
    },
    IntegerNeg(IntegerType),
    FloatNeg(FloatType),
    BoolNot,
}

impl ScalarOperation {
    /// Evaluate admitted operands. Domain checks precede arithmetic faults.
    #[inline(always)]
    pub fn evaluate(
        self,
        lhs: u64,
        rhs: u64,
        overflow: OverflowPolicy,
    ) -> Result<u64, ScalarError> {
        // AND, OR and XOR preserve the sign or zero extension of both inputs.
        macro_rules! bits {
            ($domain:expr, $op:tt) => {{
                integer::validate($domain, lhs)?;
                integer::validate($domain, rhs)?;
                Ok(lhs $op rhs)
            }};
        }
        macro_rules! float {
            ($domain:expr, $op:tt) => {
                Ok(match $domain {
                    FloatType::F32 => u64::from((f32::from_bits(lhs as u32) $op f32::from_bits(rhs as u32)).to_bits()),
                    FloatType::F64 => (f64::from_bits(lhs) $op f64::from_bits(rhs)).to_bits(),
                })
            };
        }
        match self {
            Self::Integer { domain, op } => integer::binary(domain, op, lhs, rhs, overflow),
            Self::BitAnd(domain) => bits!(domain, &),
            Self::BitOr(domain) => bits!(domain, |),
            Self::BitXor(domain) => bits!(domain, ^),
            Self::BitNot(domain) => {
                integer::validate(domain, lhs)?;
                Ok(integer::extend(domain, !lhs))
            }
            Self::FloatAdd(domain) => float!(domain, +),
            Self::FloatSub(domain) => float!(domain, -),
            Self::FloatMul(domain) => float!(domain, *),
            Self::FloatDiv(domain) => float!(domain, /),
            Self::FloatRem(domain) => float!(domain, %),
            Self::Shift { kind, count_domain } => integer::shift(kind, count_domain, lhs, rhs),
            Self::Compare { domain, condition } => domain.evaluate(condition, lhs, rhs),
            Self::IntegerConvert { source, target } => {
                integer::validate(source, lhs)?;
                Ok(integer::extend(target, lhs))
            }
            Self::IntegerToFloat { source, target } => {
                integer::validate(source, lhs)?;
                // Round once, directly from the correctly extended integer.
                Ok(match (source.layout().1, target) {
                    (true, FloatType::F32) => u64::from((lhs as i64 as f32).to_bits()),
                    (false, FloatType::F32) => u64::from((lhs as f32).to_bits()),
                    (true, FloatType::F64) => (lhs as i64 as f64).to_bits(),
                    (false, FloatType::F64) => (lhs as f64).to_bits(),
                })
            }
            Self::FloatToInteger { source, target } => {
                let value = match source {
                    FloatType::F32 => f64::from(f32::from_bits(lhs as u32)),
                    FloatType::F64 => f64::from_bits(lhs),
                };
                Ok(float_to_integer(value, target) as u64)
            }
            Self::FloatConvert { source, target } => Ok(match (source, target) {
                (FloatType::F32, FloatType::F64) => f64::from(f32::from_bits(lhs as u32)).to_bits(),
                (FloatType::F64, FloatType::F32) => {
                    u64::from((f64::from_bits(lhs) as f32).to_bits())
                }
                _ => lhs,
            }),
            Self::BoolToInteger { target } => Ok(integer::extend(target, lhs)),
            Self::IntegerNeg(domain) => {
                integer::binary(domain, IntegerBinaryOp::Sub, 0, lhs, overflow)
            }
            Self::FloatNeg(FloatType::F32) => Ok(lhs ^ (1 << 31)),
            Self::FloatNeg(FloatType::F64) => Ok(lhs ^ (1 << 63)),
            Self::BoolNot => Ok(u64::from(lhs == 0)),
        }
    }
}
