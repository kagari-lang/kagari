//! Execution of linked Compact scalar escapes.

use super::{CallFrame, Execution, Fault};
use kagari_bytecode::word::{Opcode, numeric::NumericEvaluation, read::InstructionWords};
use kagari_types::{
    arithmetic::{ArithmeticError, IntegerBinaryOp, i32_binary},
    scalar::error::ScalarError,
};

impl Execution<'_> {
    pub(super) fn numeric(
        &mut self,
        frame: CallFrame,
        instruction: InstructionWords,
        evaluation: NumericEvaluation,
    ) -> Result<(), Fault> {
        let lanes = instruction.lanes;
        let slot = |index| frame.scalar_base as usize + index as usize;
        let lhs = self.scratch.scalars[slot(lanes.b())];
        let rhs = if instruction.opcode == Opcode::NumericBinary {
            self.scratch.scalars[slot(lanes.c())]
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
        self.scratch.scalars[slot(lanes.a())] = value;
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

pub(super) fn scalar_fault(error: ScalarError) -> Fault {
    match error {
        ScalarError::Arithmetic(ArithmeticError::Overflow) => Fault::Overflow,
        error => Fault::Numeric(error),
    }
}
