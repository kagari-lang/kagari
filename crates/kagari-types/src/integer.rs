//! Fixed-width integer operations shared by constant evaluation and execution.
use crate::{
    arithmetic::{self, IntegerBinaryOp},
    scalar::error::ScalarError,
};
use serde::{Deserialize, Serialize};

/// Ordinary operators. Required constants always check arithmetic, while
/// executable instructions use the policy of the compiled program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntegerOp {
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl IntegerOp {
    pub const fn arithmetic(self) -> Option<IntegerBinaryOp> {
        Some(match self {
            Self::Add => IntegerBinaryOp::Add,
            Self::Sub => IntegerBinaryOp::Sub,
            Self::Mul => IntegerBinaryOp::Mul,
            Self::Div => IntegerBinaryOp::Div,
            Self::Rem => IntegerBinaryOp::Rem,
            Self::BitAnd | Self::BitOr | Self::BitXor | Self::BitNot | Self::Shl | Self::Shr => {
                return None;
            }
        })
    }
}

/// Preserve the low bits and interpret the result in the destination domain.
#[inline]
pub fn wrap(value: i128, bits: u32, signed: bool) -> i128 {
    let modulus = 1i128 << bits;
    let value = value & (modulus - 1);
    if signed && value >= modulus / 2 {
        value - modulus
    } else {
        value
    }
}

/// Mask a shift count to the admitted left operand width (8, 16, 32 or 64).
///
/// Returns a shift error for negative counts before narrowing.
#[inline]
pub fn shift_count(count: i128, width: u32) -> Result<u32, ScalarError> {
    if count < 0 {
        return Err(ScalarError::ShiftOutOfRange);
    }
    Ok(count as u32 & (width - 1))
}

/// Evaluate in the selected fixed-width domain with checked arithmetic.
///
/// # Errors
///
/// Rejects unsupported widths before shift counts, then preserves arithmetic
/// overflow and zero-divisor reasons. Operand-domain admission belongs to callers.
#[inline]
pub fn integer_operation(
    op: IntegerOp,
    lhs: i128,
    rhs: i128,
    bits: u32,
    signed: bool,
) -> Result<i128, ScalarError> {
    if !matches!(bits, 8 | 16 | 32 | 64) {
        return Err(ScalarError::InvalidIntegerWidth);
    }
    let result = match op {
        IntegerOp::BitAnd => lhs & rhs,
        IntegerOp::BitOr => lhs | rhs,
        IntegerOp::BitXor => lhs ^ rhs,
        IntegerOp::BitNot => !lhs,
        IntegerOp::Shl => lhs << shift_count(rhs, bits)?,
        IntegerOp::Shr => lhs >> shift_count(rhs, bits)?,
        _ => {
            let arithmetic = op.arithmetic().expect("exhausted bitwise operations");
            return arithmetic::fixed_binary(arithmetic, lhs, rhs, bits, signed)
                .map_err(ScalarError::from);
        }
    };
    Ok(wrap(result, bits, signed))
}

/// Explicit arithmetic policies, independent of the engine build profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IntegerMethod {
    WrappingAdd,
    WrappingSub,
    WrappingMul,
    CheckedAdd,
    CheckedSub,
    CheckedMul,
    CheckedDiv,
    CheckedRem,
    OverflowingAdd,
    OverflowingSub,
    OverflowingMul,
    SaturatingAdd,
    SaturatingSub,
    SaturatingMul,
    WrappingAddSigned,
    RotateLeft,
    RotateRight,
}

impl IntegerMethod {
    pub fn checked(self) -> bool {
        matches!(
            self,
            Self::CheckedAdd
                | Self::CheckedSub
                | Self::CheckedMul
                | Self::CheckedDiv
                | Self::CheckedRem
        )
    }

    pub fn overflowing(self) -> bool {
        matches!(
            self,
            Self::OverflowingAdd | Self::OverflowingSub | Self::OverflowingMul
        )
    }

    pub fn allocates(self) -> bool {
        self.checked() || self.overflowing()
    }
}

#[inline]
pub fn bounds(bits: u32, signed: bool) -> (i128, i128) {
    if signed {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    } else {
        (0, (1i128 << bits) - 1)
    }
}

/// Returns the policy-selected value and an overflow/undefined-operation flag.
pub fn arithmetic_method(
    op: IntegerMethod,
    lhs: i128,
    rhs: i128,
    bits: u32,
    signed: bool,
) -> (i128, bool) {
    let (minimum, maximum) = bounds(bits, signed);
    if matches!(op, IntegerMethod::RotateLeft | IntegerMethod::RotateRight) {
        let shift = (rhs % i128::from(bits)) as u32;
        let value = wrap(lhs, bits, false);
        let result = if op == IntegerMethod::RotateLeft {
            (value << shift) | (value >> (bits - shift))
        } else {
            (value >> shift) | (value << (bits - shift))
        };
        return (wrap(result, bits, signed), false);
    }
    let exact = match op {
        IntegerMethod::WrappingAdd
        | IntegerMethod::CheckedAdd
        | IntegerMethod::OverflowingAdd
        | IntegerMethod::SaturatingAdd
        | IntegerMethod::WrappingAddSigned => lhs.checked_add(rhs),
        IntegerMethod::WrappingSub
        | IntegerMethod::CheckedSub
        | IntegerMethod::OverflowingSub
        | IntegerMethod::SaturatingSub => lhs.checked_sub(rhs),
        IntegerMethod::WrappingMul
        | IntegerMethod::CheckedMul
        | IntegerMethod::OverflowingMul
        | IntegerMethod::SaturatingMul => lhs.checked_mul(rhs),
        IntegerMethod::CheckedDiv => lhs.checked_div(rhs),
        IntegerMethod::CheckedRem if signed && lhs == minimum && rhs == -1 => None,
        IntegerMethod::CheckedRem => lhs.checked_rem(rhs),
        IntegerMethod::RotateLeft | IntegerMethod::RotateRight => unreachable!(),
    };
    let overflow = exact.is_none_or(|v| v < minimum || v > maximum);
    let wrapped = exact.unwrap_or_else(|| match op {
        IntegerMethod::WrappingMul
        | IntegerMethod::OverflowingMul
        | IntegerMethod::SaturatingMul => lhs.wrapping_mul(rhs),
        _ => 0,
    });
    if matches!(
        op,
        IntegerMethod::SaturatingAdd | IntegerMethod::SaturatingSub | IntegerMethod::SaturatingMul
    ) {
        // Only unsigned 64-bit multiplication can overflow the i128 intermediate.
        return (exact.unwrap_or(maximum).clamp(minimum, maximum), overflow);
    }
    (wrap(wrapped, bits, signed), overflow)
}

#[cfg(test)]
mod properties;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_width_precedes_shift_validation() {
        for bits in [0, 1, 7, 128, u32::MAX] {
            assert_eq!(
                integer_operation(IntegerOp::Shl, 1, -1, bits, true),
                Err(ScalarError::InvalidIntegerWidth)
            );
        }
        for count in [-1, i128::MIN] {
            assert_eq!(
                integer_operation(IntegerOp::Shl, 1, count, 32, true),
                Err(ScalarError::ShiftOutOfRange)
            );
        }
    }

    #[test]
    fn explicit_policies_match_rust_at_every_width_boundary() {
        macro_rules! compare {
            ($ty:ty, $signed:expr) => {{
                let values: &[$ty] = &[<$ty>::MIN, <$ty>::MAX, 0, 1, 2, 42];
                for &lhs in values {
                    for &rhs in values {
                        let run = |op| {
                            arithmetic_method(op, lhs as i128, rhs as i128, <$ty>::BITS, $signed)
                        };
                        for (op, expected) in [
                            (IntegerMethod::WrappingAdd, lhs.wrapping_add(rhs)),
                            (IntegerMethod::WrappingSub, lhs.wrapping_sub(rhs)),
                            (IntegerMethod::WrappingMul, lhs.wrapping_mul(rhs)),
                            (IntegerMethod::SaturatingAdd, lhs.saturating_add(rhs)),
                            (IntegerMethod::SaturatingSub, lhs.saturating_sub(rhs)),
                            (IntegerMethod::SaturatingMul, lhs.saturating_mul(rhs)),
                        ] {
                            assert_eq!(
                                run(op).0,
                                expected as i128,
                                "{} {lhs} {op:?} {rhs}",
                                stringify!($ty)
                            );
                        }
                        for (op, expected) in [
                            (IntegerMethod::CheckedAdd, lhs.checked_add(rhs)),
                            (IntegerMethod::CheckedSub, lhs.checked_sub(rhs)),
                            (IntegerMethod::CheckedMul, lhs.checked_mul(rhs)),
                            (IntegerMethod::CheckedDiv, lhs.checked_div(rhs)),
                            (IntegerMethod::CheckedRem, lhs.checked_rem(rhs)),
                        ] {
                            let (value, overflow) = run(op);
                            assert_eq!(
                                (!overflow).then_some(value),
                                expected.map(|v| v as i128),
                                "{} {lhs} {op:?} {rhs}",
                                stringify!($ty)
                            );
                        }
                        for (op, expected) in [
                            (IntegerMethod::OverflowingAdd, lhs.overflowing_add(rhs)),
                            (IntegerMethod::OverflowingSub, lhs.overflowing_sub(rhs)),
                            (IntegerMethod::OverflowingMul, lhs.overflowing_mul(rhs)),
                        ] {
                            assert_eq!(run(op), (expected.0 as i128, expected.1));
                        }
                    }
                }
                for &value in values {
                    for count in [0, 1, 7, 8, 31, 32, 63, 64, u32::MAX] {
                        for (op, expected) in [
                            (IntegerMethod::RotateLeft, value.rotate_left(count)),
                            (IntegerMethod::RotateRight, value.rotate_right(count)),
                        ] {
                            assert_eq!(
                                arithmetic_method(
                                    op,
                                    value as i128,
                                    count as i128,
                                    <$ty>::BITS,
                                    $signed
                                )
                                .0,
                                expected as i128
                            );
                        }
                    }
                }
            }};
        }

        compare!(i8, true);
        compare!(i16, true);
        compare!(i32, true);
        compare!(i64, true);
        compare!(u8, false);
        compare!(u16, false);
        compare!(u32, false);
        compare!(u64, false);
    }
}
