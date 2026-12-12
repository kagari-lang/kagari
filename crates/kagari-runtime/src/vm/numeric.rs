//! Scalar results and error mapping at the interpreter boundary.

use super::Fault;
use kagari_types::{
    arithmetic::{ArithmeticError, IntegerBinaryOp, i32_binary},
    scalar::error::ScalarError,
};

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
