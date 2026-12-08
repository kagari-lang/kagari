//! Execution of linked Compact scalar escapes.

use super::{CallFrame, Execution, Fault};
use kagari_bytecode::compact::word::{Opcode, numeric::NumericEvaluation, read::InstructionWords};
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
        }
        .map_err(scalar_fault)?;
        self.scratch.scalars[slot(lanes.a())] = value;
        Ok(())
    }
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
