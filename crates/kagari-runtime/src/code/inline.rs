//! Choose the VM operand form once per verified body. General sequences
//! can still be consumed by native projection before this link step.

use std::sync::Arc;

use kagari_bytecode::verify::inline::InlineTarget;
use kagari_exec::{
    inline::{Input, Right, ScalarExpr, Step},
    numeric_exec::payload::operation::ScalarOperation,
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};

/// A whole scalar reduction or one verified normal exit. The field
/// operation for either unit exit is the original entry instruction.
#[derive(Debug)]
pub(crate) enum InlineAction {
    Scalar {
        value: Value,
        depth: u32,
    },
    Store,
    Conditional {
        constant: u32,
        operation: u32,
        expected: bool,
    },
}

#[derive(Debug)]
pub(crate) enum Value {
    Param(u16),
    Constant(u64),
    Add {
        lhs: u16,
        rhs: Operand,
        subtract: bool,
    },
    Field(u16),
    Choice {
        condition: u16,
        arms: Box<[ScalarExpr; 2]>,
    },
    Sequence {
        steps: Arc<[Step]>,
        result: Input,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Operand {
    Param(u16),
    Immediate(i32),
}

impl InlineAction {
    pub(super) fn prepare(target: InlineTarget) -> Option<Self> {
        let (value, depth) = match target {
            InlineTarget::Store => return Some(Self::Store),
            InlineTarget::Choice { condition, arms } => {
                return Some(Self::Scalar {
                    value: Value::Choice { condition, arms },
                    depth: 1,
                });
            }
            InlineTarget::Scalar { value, depth } => (value, depth),
        };
        let value = match value {
            ScalarExpr::Field { ordinal } => Value::Field(ordinal),
            ScalarExpr::Param(i) => Value::Param(i),
            ScalarExpr::Single(Step::Constant { bits, .. }) => Value::Constant(bits),
            ScalarExpr::Single(Step::Numeric {
                op:
                    ScalarOperation::Integer {
                        domain: IntegerType::I32,
                        op: op @ (IntegerBinaryOp::Add | IntegerBinaryOp::Sub),
                    },
                lhs: Input::Param(lhs),
                rhs: Some(rhs),
            }) => Value::Add {
                lhs,
                rhs: match rhs {
                    Right::Input(Input::Param(i)) => Operand::Param(i),
                    Right::Immediate(n) => Operand::Immediate(n),
                    Right::Input(Input::Step(_)) => return None,
                },
                subtract: op == IntegerBinaryOp::Sub,
            },
            ScalarExpr::Compute { steps, result } => Value::Sequence { steps, result },
            _ => return None,
        };
        Some(Self::Scalar { value, depth })
    }
}
