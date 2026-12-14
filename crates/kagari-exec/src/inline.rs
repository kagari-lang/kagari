//! Ordered scalar computations shared by the interpreter and native projection.
//! Verification derives these from the admitted program. None are wire input.

use std::{slice, sync::Arc};

use crate::{abi::representation::ValueType, numeric_exec::payload::operation::ScalarOperation};

/// Limit the final, flattened work even when a callee occurs several times.
pub const MAX_STEPS: usize = 8;

/// A scalar parameter (including captures) or an earlier step in this computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Param(u16),
    Step(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    Input(Input),
    Immediate(i32),
}

/// The index of each step names its single result. A dead result does not
/// imply a dead step. In particular an unused checked product can still trap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Constant {
        ty: ValueType,
        bits: u64,
    },
    Numeric {
        op: ScalarOperation,
        lhs: Input,
        rhs: Option<Right>,
    },
}

/// A field names the declaring body's relocated operation. Numeric steps
/// never read storage. On any miss the original call owns fault reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarExpr {
    Param(u16),
    Single(Step),
    Field { ordinal: u16 },
    Compute { steps: Arc<[Step]>, result: Input },
}

impl ScalarExpr {
    /// Borrow the ordered steps and returned value. Field access must use
    /// the declaring body's prepared operation instead.
    pub fn computation(&self) -> Option<(&[Step], Input)> {
        match self {
            Self::Param(i) => Some((&[], Input::Param(*i))),
            Self::Single(step) => Some((slice::from_ref(step), Input::Step(0))),
            Self::Compute { steps, result } => Some((steps, *result)),
            Self::Field { .. } => None,
        }
    }
}
