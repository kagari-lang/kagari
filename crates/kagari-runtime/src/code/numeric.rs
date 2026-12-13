//! Link a bounded set of frequent operations directly into the numeric
//! extension. Other operations use the high bit and a body-local index.
//! These keys are private to the prepared body; they never enter the wire product.

use super::PreparedFunc;
use kagari_bytecode::word::{CompactOp, MAX_FUNCTION_WORDS};
use kagari_exec::numeric_exec::payload::{
    comparison::{Comparison, ComparisonDomain},
    operation::{FloatType, ScalarOperation, ShiftKind},
};
use kagari_types::{
    arithmetic::IntegerBinaryOp,
    scalar::{IntegerType, error::ScalarError},
};

const INDEXED: u32 = 1 << 31;
const _: () = assert!(MAX_FUNCTION_WORDS < INDEXED as usize);

// Floating multiply/add recurrences alternate between two operations. Keep
// these four keys as two independent bits, outside the general jump table.
const MULTIPLY: u32 = 2;
const SINGLE: u32 = 1;
const FLOAT_KEYS: u32 = 4;

#[inline]
fn evaluate_float(key: u32, lhs: u64, rhs: u64) -> Result<u64, ScalarError> {
    let width = if key & SINGLE == 0 {
        FloatType::F64
    } else {
        FloatType::F32
    };
    if key & MULTIPLY == 0 {
        ScalarOperation::FloatAdd(width).evaluate(lhs, rhs)
    } else {
        ScalarOperation::FloatMul(width).evaluate(lhs, rhs)
    }
}

// Keep selection and execution in one list. Each direct arm passes a constant
// operation to the same checked evaluator as the general path.
macro_rules! direct_keys {
    ($($tag:literal => $name:ident = $operation:expr),+ $(,)?) => {
        $(
            const $name: ScalarOperation = $operation;
            const _: () = assert!($tag >= FLOAT_KEYS && $tag < INDEXED);
        )+

        pub(super) fn prepare(op: ScalarOperation, sites: &mut Vec<ScalarOperation>) -> CompactOp {
            match op {
                ScalarOperation::FloatAdd(width) => CompactOp(u32::from(width == FloatType::F32)),
                ScalarOperation::FloatMul(width) => {
                    CompactOp(MULTIPLY | u32::from(width == FloatType::F32))
                }
                $($name => CompactOp($tag),)+
                _ => {
                    let index = u32::try_from(sites.len()).expect("numeric sites bounded by word count");
                    sites.push(op);
                    CompactOp(INDEXED | index)
                }
            }
        }

        impl PreparedFunc {
            #[inline]
            pub(crate) fn evaluate_numeric(
                &self,
                payload: u32,
                lhs: u64,
                rhs: u64,
            ) -> Result<u64, ScalarError> {
                if payload < FLOAT_KEYS {
                    return evaluate_float(payload, lhs, rhs);
                }
                match payload {
                    $($tag => $name.evaluate(lhs, rhs),)+
                    _ => self.numeric_sites[(payload & !INDEXED) as usize].evaluate(lhs, rhs),
                }
            }
        }
    };
}

direct_keys! {
    4 => ADD_U32 = ScalarOperation::Integer { domain: IntegerType::U32, op: IntegerBinaryOp::Add },
    5 => ADD_U64 = ScalarOperation::Integer { domain: IntegerType::U64, op: IntegerBinaryOp::Add },
    6 => DIV_I32 = ScalarOperation::Integer { domain: IntegerType::I32, op: IntegerBinaryOp::Div },
    7 => XOR_I32 = ScalarOperation::BitXor(IntegerType::I32),
    8 => SHL_I32 = ScalarOperation::Shift {
        kind: ShiftKind::Left(IntegerType::I32),
        count_domain: IntegerType::U32,
    },
    9 => SHR_I32 = ScalarOperation::Shift {
        kind: ShiftKind::Right(IntegerType::I32),
        count_domain: IntegerType::U32,
    },
    10 => SUB_F64 = ScalarOperation::FloatSub(FloatType::F64),
    11 => DIV_F64 = ScalarOperation::FloatDiv(FloatType::F64),
    12 => GT_F64 = ScalarOperation::Compare {
        domain: ComparisonDomain::F64,
        condition: Comparison::Gt,
    },
}
