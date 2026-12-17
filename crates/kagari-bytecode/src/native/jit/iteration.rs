//! Lower a bound integer cursor to ordinary scalar definitions at the
//! replaced Compact operations. No cursor survives as a managed object.

use crate::{
    native::ssa::definitions::Definitions,
    verify::iteration::Action,
    word::numeric::{NumericBinaryOp, NumericOp},
};
use kagari_exec::{
    jit::{JitInstruction, ScalarOperand},
    numeric_exec::payload::operation::ScalarOperation,
};
use kagari_types::scalar::BuiltinType;

pub(super) fn project(
    action: Action,
    pc: usize,
    definitions: &mut Definitions,
    block: &mut Vec<JitInstruction>,
) {
    let mut emit = |mut op| {
        definitions.instruction(&mut op);
        block.push(op);
    };
    match action {
        Action::Skip => {}
        Action::Bounds {
            first,
            limit,
            start,
            end,
        } => {
            emit(JitInstruction::Copy {
                dst: first,
                src: start,
            });
            emit(JitInstruction::Copy {
                dst: limit,
                src: end,
            });
        }
        Action::Open {
            cursor,
            first,
            limit,
            ty,
            inclusive,
        } => {
            let last = cursor + 1;
            let ready = cursor + 2;
            let comparison = if inclusive {
                NumericBinaryOp::Le
            } else {
                NumericBinaryOp::Lt
            };
            emit(JitInstruction::Copy {
                dst: cursor,
                src: first,
            });
            emit(binary(pc, comparison, ty, ready, first, limit));
            emit(JitInstruction::Constant {
                dst: cursor + 3,
                bits: 0,
            });
            if inclusive {
                emit(JitInstruction::Copy {
                    dst: last,
                    src: limit,
                });
            } else {
                // An empty exclusive range can end at MIN. Only a nonempty
                // range has a representable predecessor of its limit.
                emit(step(pc, ty, last, ready));
                emit(binary(pc, NumericBinaryOp::Sub, ty, last, limit, last));
            }
        }
        Action::Test { cursor, dst } => {
            emit(JitInstruction::Copy {
                dst,
                src: cursor + 2,
            });
        }
        Action::Yield { cursor, dst, ty } => {
            let last = cursor + 1;
            let ready = cursor + 2;
            let delta = cursor + 3;
            // Delay the step until a successful pull. The initial delta
            // is zero. Every later pull follows a value below last, so
            // even the closed maximum needs no wrapping successor.
            emit(binary(pc, NumericBinaryOp::Add, ty, cursor, cursor, delta));
            emit(JitInstruction::Copy { dst, src: cursor });
            emit(binary(pc, NumericBinaryOp::NotEq, ty, ready, cursor, last));
            emit(JitInstruction::Constant {
                dst: delta,
                bits: 1,
            });
        }
    }
}

fn step(pc: usize, ty: BuiltinType, dst: u32, ready: u32) -> JitInstruction {
    JitInstruction::Numeric {
        pc,
        fits: false,
        op: ScalarOperation::conversion(BuiltinType::Bool, ty).expect("verified integer cursor"),
        dst,
        lhs: ScalarOperand::Slot(ready),
        rhs: None,
    }
}

fn binary(
    pc: usize,
    op: NumericBinaryOp,
    ty: BuiltinType,
    dst: u32,
    lhs: u32,
    rhs: u32,
) -> JitInstruction {
    // Compact selects extended comparison carriers and exact-width arithmetic.
    let contract = NumericOp::Binary {
        op,
        input: ty,
        rhs: ty,
    }
    .contract()
    .expect("verified integer cursor");
    JitInstruction::Numeric {
        pc,
        // Open subtracts one only above MIN. Yield adds one only
        // after a value strictly below the last item. No user arithmetic shares this PC.
        fits: matches!(op, NumericBinaryOp::Sub | NumericBinaryOp::Add),
        op: contract.evaluation,
        dst,
        lhs: ScalarOperand::Slot(lhs),
        rhs: Some(ScalarOperand::Slot(rhs)),
    }
}
