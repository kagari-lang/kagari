//! Closed integer-method contracts shared by verification and native execution.

use super::payload::operation::FloatType;
use kagari_types::{
    integer::{IntegerMethod, arithmetic_method},
    language::binding,
    scalar::BuiltinType,
    ty::Ty,
};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegerMethodContract {
    receiver: BuiltinType,
    rhs: BuiltinType,
    method: IntegerMethod,
}

impl IntegerMethodContract {
    pub fn new(method: IntegerMethod, receiver: BuiltinType) -> Option<Self> {
        receiver.integer_layout()?;
        let rhs = match method {
            IntegerMethod::RotateLeft | IntegerMethod::RotateRight => BuiltinType::U32,
            IntegerMethod::WrappingAddSigned => match receiver {
                BuiltinType::U8 => BuiltinType::I8,
                BuiltinType::U16 => BuiltinType::I16,
                BuiltinType::U32 => BuiltinType::I32,
                BuiltinType::U64 => BuiltinType::I64,
                _ => return None,
            },
            IntegerMethod::WrappingAdd
            | IntegerMethod::WrappingSub
            | IntegerMethod::WrappingMul
            | IntegerMethod::CheckedAdd
            | IntegerMethod::CheckedSub
            | IntegerMethod::CheckedMul
            | IntegerMethod::CheckedDiv
            | IntegerMethod::CheckedRem
            | IntegerMethod::OverflowingAdd
            | IntegerMethod::OverflowingSub
            | IntegerMethod::OverflowingMul
            | IntegerMethod::SaturatingAdd
            | IntegerMethod::SaturatingSub
            | IntegerMethod::SaturatingMul => receiver,
        };
        Some(Self {
            receiver,
            rhs,
            method,
        })
    }

    pub fn operation(self) -> IntegerMethod {
        self.method
    }

    /// Inputs already carry the canonical extension of their declared type.
    pub fn evaluate(self, left: u64, right: u64) -> (i128, bool) {
        let (width, signed) = self.receiver.integer_layout().expect("integer receiver");
        let (_, rhs_signed) = self.rhs.integer_layout().expect("integer operand");
        let extend = |bits: u64, signed| {
            if signed {
                i128::from(bits as i64)
            } else {
                i128::from(bits)
            }
        };
        arithmetic_method(
            self.method,
            extend(left, signed),
            extend(right, rhs_signed),
            width,
            signed,
        )
    }

    pub fn parameters(self) -> [BuiltinType; 2] {
        [self.receiver, self.rhs]
    }

    pub fn rhs(self) -> BuiltinType {
        self.rhs
    }

    /// Resolve the semantic result using the retained declaration scope.
    /// Returns None for checked methods if core Option is not registered.
    pub fn result(self) -> Option<Ty> {
        let value = Ty::builtin(self.receiver);
        if self.method.checked() {
            Some(binding::option(value))
        } else if self.method.overflowing() {
            Some(Ty::tuple(vec![value, Ty::builtin(BuiltinType::Bool)]))
        } else {
            Some(value)
        }
    }
}

/// Closed process-local leaves shared by the interpreter and installed JIT.
/// Only infallible, non-allocating operations without Runtime state belong here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryMath {
    Sin,
    Cos,
    Tan,
}

macro_rules! math_leaf {
    ($width:ident) => {
        pub fn $width(self) -> extern "C" fn($width) -> $width {
            extern "C" fn sin(x: $width) -> $width {
                x.sin()
            }

            extern "C" fn cos(x: $width) -> $width {
                x.cos()
            }

            extern "C" fn tan(x: $width) -> $width {
                x.tan()
            }

            match self {
                Self::Sin => sin,
                Self::Cos => cos,
                Self::Tan => tan,
            }
        }
    };
}

impl UnaryMath {
    math_leaf!(f32);
    math_leaf!(f64);
}

/// Installed methods with one direct scalar result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericMethod {
    Integer(IntegerMethodContract),
    Min(BuiltinType),
    Max(BuiltinType),
    Clamp(BuiltinType),
    Abs(FloatType),
    Sqrt(FloatType),
    Math(FloatType, UnaryMath),
}
