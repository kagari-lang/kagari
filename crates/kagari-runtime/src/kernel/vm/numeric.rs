//! Execution of linked Compact scalar escapes.

use super::{CallFrame, Execution, Fault};
use kagari_bytecode::compact::word::{Opcode, numeric::NumericEvaluation, read::InstructionWords};
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};

impl Execution<'_> {
    pub(super) fn numeric(
        &mut self,
        frame: CallFrame,
        instruction: InstructionWords,
    ) -> Result<(), Fault> {
        let evaluation = self
            .body(frame)
            .numeric_site(instruction.extension().bits());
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
        }
        .map_err(scalar_fault)?;
        self.scratch.scalars[slot(lanes.a())] = value;
        Ok(())
    }
}

pub(super) fn scalar_fault(error: ScalarError) -> Fault {
    match error {
        ScalarError::Arithmetic(ArithmeticError::Overflow) => Fault::Overflow,
        error => Fault::Numeric(error),
    }
}
