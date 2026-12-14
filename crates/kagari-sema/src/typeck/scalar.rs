//! Decoded scalar facts using the shared numeric semantics, separate from source literal spelling.

use kagari_hir::hir::expr::{
    literal::{Literal, LiteralKind},
    ops::BinaryOp,
};
use kagari_source::literal::{self, LiteralError};
use kagari_types::{
    integer::IntegerOp,
    numeric::{self, Number},
    scalar::{BuiltinType, IntegerType},
    surface::builtin_type,
    ty::{Ty, TyKind},
};

#[cfg(test)]
mod tests;

/// Map an operator on builtin integers for constant evaluation and lowering.
/// Operand admission and the choice of arithmetic policy belong to the caller.
pub fn integer_operator(op: BinaryOp) -> Option<IntegerOp> {
    Some(match op {
        BinaryOp::Add => IntegerOp::Add,
        BinaryOp::Sub => IntegerOp::Sub,
        BinaryOp::Mul => IntegerOp::Mul,
        BinaryOp::Div => IntegerOp::Div,
        BinaryOp::Rem => IntegerOp::Rem,
        BinaryOp::BitAnd => IntegerOp::BitAnd,
        BinaryOp::BitOr => IntegerOp::BitOr,
        BinaryOp::BitXor => IntegerOp::BitXor,
        BinaryOp::Shl => IntegerOp::Shl,
        BinaryOp::Shr => IntegerOp::Shr,
        _ => return None,
    })
}

/// A checked scalar fact shared by literals, const evaluation and code generation.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarValue {
    /// The unit value `()`.
    Unit,
    /// A decoded boolean.
    Bool(bool),
    /// An integer payload and its selected semantic width/sign tag; use `integer` for checked construction.
    Integer {
        /// Mathematical integer payload stored as `i128`, including i32/u64 values.
        value: i128,
        /// Semantic integer type whose bounds must contain the payload.
        ty: IntegerType,
    },
    /// A single-precision floating-point value.
    F32(f32),
    /// A double-precision floating-point value.
    F64(f64),
    /// Decoded string content without source delimiters.
    String(String),
    /// One decoded Unicode scalar, without source delimiters.
    Char(char),
}

/// An integer fact cannot be represented in its selected semantic type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.message())]
pub struct IntegerRangeError;

impl IntegerRangeError {
    /// Returns the source diagnostic used for an out-of-range integer literal.
    pub fn message(self) -> &'static str {
        "integer literal is outside the target type range"
    }
}

/// A source literal could not produce a scalar fact of the selected HIR type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ScalarLiteralError {
    #[error(transparent)]
    Source(#[from] LiteralError),
    #[error(transparent)]
    IntegerRange(#[from] IntegerRangeError),
    #[error("integer literal requires an integer type")]
    ExpectedIntegerType,
    #[error("unsigned integers do not support negation")]
    UnsignedNegation,
    #[error("invalid f32 literal")]
    InvalidF32,
    #[error("float literal is outside the finite f32 range")]
    NonFiniteF32,
    #[error("invalid f64 literal")]
    InvalidF64,
    #[error("float literal is outside the finite f64 range")]
    NonFiniteF64,
    #[error("floating-point literal requires f32 or f64")]
    ExpectedFloatType,
    #[error("invalid bool literal")]
    InvalidBool,
}

impl ScalarValue {
    /// Returns the intrinsic semantic type implied by the value tag.
    pub fn ty(&self) -> Ty {
        Ty::builtin(match self {
            Self::Unit => BuiltinType::Unit,
            Self::Bool(_) => BuiltinType::Bool,
            Self::Integer { ty, .. } => ty.builtin_type(),
            Self::F32(_) => BuiltinType::F32,
            Self::F64(_) => BuiltinType::F64,
            Self::String(_) => BuiltinType::String,
            Self::Char(_) => BuiltinType::Char,
        })
    }

    pub(crate) fn parse(literal: &Literal) -> Result<Self, ScalarLiteralError> {
        Self::parse_expected(literal, None, false)
    }

    pub(crate) fn parse_expected(
        literal: &Literal,
        expected: Option<BuiltinType>,
        negative: bool,
    ) -> Result<Self, ScalarLiteralError> {
        let (digits, suffix) = literal::numeric_literal_parts(&literal.text);
        let suffix_type = suffix.and_then(builtin_type);
        let expected = expected.filter(|ty| {
            if literal.kind == LiteralKind::Float {
                matches!(ty, BuiltinType::F32 | BuiltinType::F64)
            } else {
                matches!(
                    ty,
                    BuiltinType::I8
                        | BuiltinType::I16
                        | BuiltinType::I32
                        | BuiltinType::I64
                        | BuiltinType::U8
                        | BuiltinType::U16
                        | BuiltinType::U32
                        | BuiltinType::U64
                )
            }
        });
        match literal.kind {
            LiteralKind::Number => {
                let ty =
                    IntegerType::from_builtin(suffix_type.or(expected).unwrap_or(BuiltinType::I32))
                        .ok_or(ScalarLiteralError::ExpectedIntegerType)?;
                if negative && !ty.layout().1 {
                    return Err(ScalarLiteralError::UnsignedNegation);
                }
                let value = i128::from(literal::parse_integer_literal(&literal.text)?);
                Ok(Self::integer(if negative { -value } else { value }, ty)?)
            }
            LiteralKind::Float => {
                let compact = digits.replace('_', "");
                let ty = suffix_type.or(expected).unwrap_or(BuiltinType::F64);
                if ty == BuiltinType::F32 {
                    let value: f32 = compact
                        .parse()
                        .map_err(|_| ScalarLiteralError::InvalidF32)?;
                    if !value.is_finite() {
                        return Err(ScalarLiteralError::NonFiniteF32);
                    }
                    Ok(Self::F32(if negative { -value } else { value }))
                } else if ty == BuiltinType::F64 {
                    let value: f64 = compact
                        .parse()
                        .map_err(|_| ScalarLiteralError::InvalidF64)?;
                    if !value.is_finite() {
                        return Err(ScalarLiteralError::NonFiniteF64);
                    }
                    Ok(Self::F64(if negative { -value } else { value }))
                } else {
                    Err(ScalarLiteralError::ExpectedFloatType)
                }
            }
            LiteralKind::Bool => match literal.text.as_str() {
                "true" => Ok(Self::Bool(true)),
                "false" => Ok(Self::Bool(false)),
                _ => Err(ScalarLiteralError::InvalidBool),
            },
            LiteralKind::String => Ok(Self::String(literal.text.clone())),
            LiteralKind::Char => Ok(Self::Char(literal::decode_char_literal(&literal.text)?)),
            LiteralKind::Byte(value) => Ok(Self::integer(i128::from(value), IntegerType::U8)?),
        }
    }

    /// Constructs an integer fact after checking the selected type's range.
    ///
    /// # Errors
    ///
    /// Returns an error if `value` lies outside `ty.bounds()`.
    pub fn integer(value: i128, ty: IntegerType) -> Result<Self, IntegerRangeError> {
        let (min, max) = ty.bounds();
        if !(min..=max).contains(&value) {
            return Err(IntegerRangeError);
        }
        Ok(Self::Integer { value, ty })
    }
}

impl ScalarValue {
    /// Applies the shared numeric conversion rules; returns `None` for unsupported source/target types.
    pub fn cast_numeric(self, target: BuiltinType) -> Option<Self> {
        let TyKind::Builtin(source) = self.ty().into_kind() else {
            return None;
        };
        if !source.can_cast_to(target) {
            return None;
        }
        let input = match self {
            Self::Bool(v) => Number::Integer(i128::from(v)),
            Self::Integer { value, .. } => Number::Integer(value),
            Self::F32(v) => Number::F32(v),
            Self::F64(v) => Number::F64(v),
            _ => return None,
        };
        Some(match numeric::cast(input, target.number_type()?) {
            Number::Integer(v) => Self::integer(v, IntegerType::from_builtin(target)?).ok()?,
            Number::F32(v) => Self::F32(v),
            Number::F64(v) => Self::F64(v),
        })
    }
}
