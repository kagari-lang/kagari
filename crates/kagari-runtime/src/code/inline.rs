//! Choose the VM operand form once per verified body. General sequences
//! can still be consumed by native projection before this link step.

use std::sync::Arc;

use kagari_bytecode::verify::inline::InlineTarget;
use kagari_exec::{
    inline::{Input, Right, ScalarExpr, Step},
    numeric_exec::payload::operation::ScalarOperation,
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};

#[derive(Debug)]
pub(crate) struct ScalarAction {
    pub(crate) value: Value,
    pub(crate) ends: [u32; 2],
    pub(crate) depth: u32,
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

impl ScalarAction {
    pub(super) fn new(target: InlineTarget) -> Option<Self> {
        let value = match target.value {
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
        Some(Self {
            value,
            ends: target.ends,
            depth: target.depth,
        })
    }
}
