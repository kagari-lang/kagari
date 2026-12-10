//! Execution of linked Compact scalar escapes.

use super::{CallFrame, Execution, Fault};
use kagari_bytecode::word::{MAX_FUNCTION_WORDS, Opcode, numeric::NumericEvaluation};
use kagari_exec::numeric_exec::payload::operation::{FloatOperation, FloatType, ScalarOperation};
use kagari_types::{
    arithmetic::{ArithmeticError, IntegerBinaryOp, i32_binary},
    scalar::error::ScalarError,
};

// Relocated numeric extensions normally index a table with fewer entries
// than the word stream. These tags are outside that verified index range.
pub(crate) const F64_ADD_SITE: u32 = u32::MAX;
pub(crate) const F64_MUL_SITE: u32 = u32::MAX - 1;
const _: () = assert!(MAX_FUNCTION_WORDS < F64_MUL_SITE as usize);

pub(crate) fn float_site(evaluation: NumericEvaluation) -> Option<u32> {
    match evaluation {
        NumericEvaluation::Scalar(ScalarOperation::Float {
            domain: FloatType::F64,
            op,
        }) => match op {
            FloatOperation::Add => Some(F64_ADD_SITE),
            FloatOperation::Mul => Some(F64_MUL_SITE),
            _ => None,
        },
        _ => None,
    }
}

impl Execution<'_> {
    pub(super) fn numeric(&mut self, frame: CallFrame) -> Result<(), Fault> {
        let body = self.body(frame);
        let instruction = body.instruction(frame.word_pc());
        let evaluation = body.numeric_site(instruction.extension().bits());
        let slot = |index| frame.scalar_base as usize + index as usize;
        let lhs = self.scratch.scalars[slot(instruction.b())];
        let rhs = if instruction.opcode == Opcode::NumericBinary {
            self.scratch.scalars[slot(instruction.c())]
        } else {
            0
        };
        let value = match evaluation {
            NumericEvaluation::Scalar(op) => op.evaluate(lhs, rhs),
            NumericEvaluation::NegateInteger(sub) => sub.evaluate(0, lhs),
            NumericEvaluation::I32Remainder => i32_remainder(lhs as i32, rhs as i32),
            NumericEvaluation::U8Xor if (lhs | rhs) <= u64::from(u8::MAX) => Ok(lhs ^ rhs),
            NumericEvaluation::U8Xor => Err(ScalarError::InvalidOperandDomain),
            NumericEvaluation::U8ShrU32 => shr_u8(lhs, rhs),
        }
        .map_err(scalar_fault)?;
        self.scratch.scalars[slot(instruction.a())] = value;
        Ok(())
    }
}

#[inline]
fn shr_u8(lhs: u64, rhs: u64) -> Result<u64, ScalarError> {
    let value = u8::try_from(lhs).map_err(|_| ScalarError::InvalidOperandDomain)?;
    let count = u32::try_from(rhs).map_err(|_| ScalarError::InvalidOperandDomain)?;
    value
        .checked_shr(count)
        .map(u64::from)
        .ok_or(ScalarError::ShiftOutOfRange)
}

#[inline]
pub(super) fn i32_remainder(lhs: i32, rhs: i32) -> Result<u64, ScalarError> {
    i32_binary(IntegerBinaryOp::Rem, lhs, rhs)
        .map(|value| value as u64)
        .map_err(ScalarError::from)
}

/// The multiplier of a link-time reduction of an `i32` remainder by `divisor`.
///
/// Returns `None` for `-1`, `0` and `1`: `-1` overflows for `i32::MIN` and `0`
/// traps, so those keep the checked remainder as their only work.
pub(crate) fn remainder_multiplier(divisor: i32) -> Option<u32> {
    let magnitude = u64::from(divisor.unsigned_abs());
    (magnitude > 1).then(|| {
        // Granlund-Montgomery: with s = 32 + ceil(log2 magnitude),
        // floor(n * (2^32 + multiplier) / 2^s) equals floor(n / magnitude) for
        // every n below 2^32. The stored multiplier is the excess over 2^32.
        let length = 64 - (magnitude - 1).leading_zeros();
        ((1u64 << (32 + length)) / magnitude + 1 - (1 << 32)) as u32
    })
}

/// The truncated `lhs % divisor` through a multiplier from [`remainder_multiplier`].
///
/// The quotient is exact for every `i32` dividend, and a reducible divisor
/// cannot trap, so the result equals the checked remainder.
#[inline]
pub(super) fn reduced_remainder(lhs: i32, divisor: i32, multiplier: u32) -> i32 {
    let dividend = u64::from(lhs.unsigned_abs());
    let magnitude = divisor.unsigned_abs();
    let quotient = ((dividend * u64::from(multiplier)) >> 32) + dividend;
    let quotient = quotient >> (32 - (magnitude - 1).leading_zeros());
    let signed = if (lhs < 0) == (divisor < 0) {
        i64::from(quotient as u32)
    } else {
        -i64::from(quotient as u32)
    };
    (i64::from(lhs) - signed * i64::from(divisor)) as i32
}

pub(super) fn scalar_fault(error: ScalarError) -> Fault {
    match error {
        ScalarError::Arithmetic(ArithmeticError::Overflow) => Fault::Overflow,
        error => Fault::Numeric(error),
    }
}
