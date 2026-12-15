//! Exact-width arithmetic on scalar slots. Validate the entire carrier before
//! using its low bits so an invalid operand wins over a later arithmetic trap.

use super::operation::ShiftKind;
use kagari_types::{
    arithmetic::{self, IntegerBinaryOp, OverflowPolicy},
    integer::shift_count,
    scalar::{IntegerType, error::ScalarError},
};

/// Restore the canonical sign or zero extension for an integer cast.
#[inline]
pub(super) fn extend(domain: IntegerType, bits: u64) -> u64 {
    match domain {
        IntegerType::I8 => bits as i8 as u64,
        IntegerType::I16 => bits as i16 as u64,
        IntegerType::I32 => bits as i32 as u64,
        IntegerType::U8 => bits as u8 as u64,
        IntegerType::U16 => bits as u16 as u64,
        IntegerType::U32 => bits as u32 as u64,
        IntegerType::I64 | IntegerType::U64 => bits,
    }
}

// These leaf operations also run inside the indexed evaluator. Keep its
// checked result in the caller, even when direct operations share the loop.
#[inline(always)]
pub(super) fn validate(domain: IntegerType, value: u64) -> Result<(), ScalarError> {
    if extend(domain, value) != value {
        return Err(ScalarError::InvalidOperandDomain);
    }
    Ok(())
}

#[inline(always)]
pub(super) fn binary(
    domain: IntegerType,
    op: IntegerBinaryOp,
    lhs: u64,
    rhs: u64,
    overflow: OverflowPolicy,
) -> Result<u64, ScalarError> {
    macro_rules! run {
        ($ty:ty, $binary:ident) => {{
            let x = lhs as $ty;
            let y = rhs as $ty;
            if x as u64 != lhs || y as u64 != rhs {
                return Err(ScalarError::InvalidOperandDomain);
            }
            Ok(arithmetic::$binary(op, x, y, overflow)? as u64)
        }};
    }
    match domain {
        IntegerType::I8 => run!(i8, i8_binary),
        IntegerType::I16 => run!(i16, i16_binary),
        IntegerType::I32 => run!(i32, i32_binary),
        IntegerType::I64 => run!(i64, i64_binary),
        IntegerType::U8 => run!(u8, u8_binary),
        IntegerType::U16 => run!(u16, u16_binary),
        IntegerType::U32 => run!(u32, u32_binary),
        IntegerType::U64 => run!(u64, u64_binary),
    }
}

#[inline]
pub(super) fn shift(
    kind: ShiftKind,
    count_domain: IntegerType,
    lhs: u64,
    rhs: u64,
) -> Result<u64, ScalarError> {
    let domain = kind.domain();
    validate(domain, lhs)?;
    validate(count_domain, rhs)?;
    let (width, signed) = domain.layout();
    // Canonical signed slots are sign extended. A u64 with its high bit
    // set is still a nonnegative count.
    let count = if count_domain.layout().1 {
        i128::from(rhs as i64)
    } else {
        i128::from(rhs)
    };
    let rhs = shift_count(count, width)?;
    Ok(match kind {
        ShiftKind::Left(_) => extend(domain, lhs << rhs),
        ShiftKind::Right(_) if signed => ((lhs as i64) >> rhs) as u64,
        ShiftKind::Right(_) => lhs >> rhs,
    })
}
