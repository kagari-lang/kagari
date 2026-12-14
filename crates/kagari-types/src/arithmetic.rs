//! Integer arithmetic shared by constant evaluation and runtime operations.
use crate::integer;

/// Build-time semantics for ordinary runtime add, subtract, multiply and
/// signed negation. Required constants and explicit methods have their own rules.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverflowPolicy {
    #[default]
    Checked,
    Wrapping,
}

impl OverflowPolicy {
    pub const fn from_checks(enabled: bool) -> Self {
        if enabled {
            Self::Checked
        } else {
            Self::Wrapping
        }
    }

    pub const fn is_checked(self) -> bool {
        matches!(self, Self::Checked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.message())]
pub enum ArithmeticError {
    Overflow,
    DivisionByZero,
    RemainderByZero,
}

impl ArithmeticError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Overflow => "integer overflow",
            Self::DivisionByZero => "integer division by zero",
            Self::RemainderByZero => "integer remainder by zero",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegerBinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

macro_rules! binary_ops {
    ($binary:ident, $ty:ty) => {
        // Keep the checked result local to the caller across the Types/Exec
        // boundary. The indexed interpreter also passes a dynamic operation.
        #[inline(always)]
        pub fn $binary(
            op: IntegerBinaryOp,
            lhs: $ty,
            rhs: $ty,
            overflow: OverflowPolicy,
        ) -> Result<$ty, ArithmeticError> {
            match (op, overflow) {
                (IntegerBinaryOp::Add, OverflowPolicy::Wrapping) => Some(lhs.wrapping_add(rhs)),
                (IntegerBinaryOp::Sub, OverflowPolicy::Wrapping) => Some(lhs.wrapping_sub(rhs)),
                (IntegerBinaryOp::Mul, OverflowPolicy::Wrapping) => Some(lhs.wrapping_mul(rhs)),
                (IntegerBinaryOp::Add, OverflowPolicy::Checked) => lhs.checked_add(rhs),
                (IntegerBinaryOp::Sub, OverflowPolicy::Checked) => lhs.checked_sub(rhs),
                (IntegerBinaryOp::Mul, OverflowPolicy::Checked) => lhs.checked_mul(rhs),
                (IntegerBinaryOp::Div, _) => {
                    if rhs == 0 {
                        return Err(ArithmeticError::DivisionByZero);
                    }
                    lhs.checked_div(rhs)
                }
                (IntegerBinaryOp::Rem, _) => {
                    if rhs == 0 {
                        return Err(ArithmeticError::RemainderByZero);
                    }
                    lhs.checked_rem(rhs)
                }
            }
            .ok_or(ArithmeticError::Overflow)
        }
    };
}

binary_ops!(i8_binary, i8);
binary_ops!(i16_binary, i16);
binary_ops!(i32_binary, i32);
binary_ops!(i64_binary, i64);
binary_ops!(u8_binary, u8);
binary_ops!(u16_binary, u16);
binary_ops!(u32_binary, u32);
binary_ops!(u64_binary, u64);

/// Exact source-width arithmetic with native-width checks for all domains.
#[inline]
pub fn fixed_binary(
    op: IntegerBinaryOp,
    lhs: i128,
    rhs: i128,
    bits: u32,
    signed: bool,
) -> Result<i128, ArithmeticError> {
    let (min, max) = integer::bounds(bits, signed);
    if lhs < min || lhs > max || rhs < min || rhs > max {
        return Err(ArithmeticError::Overflow);
    }
    macro_rules! run {
        ($function:ident, $ty:ty) => {
            $function(op, lhs as $ty, rhs as $ty, OverflowPolicy::Checked).map(i128::from)
        };
    }
    match (bits, signed) {
        (8, true) => run!(i8_binary, i8),
        (16, true) => run!(i16_binary, i16),
        (32, true) => run!(i32_binary, i32),
        (64, true) => run!(i64_binary, i64),
        (8, false) => run!(u8_binary, u8),
        (16, false) => run!(u16_binary, u16),
        (32, false) => run!(u32_binary, u32),
        (64, false) => run!(u64_binary, u64),
        _ => Err(ArithmeticError::Overflow),
    }
}
