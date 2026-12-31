//! Select common register binaries at primary dispatch. Remaining forms
//! use direct numeric keys or the high bit and a body-local index.
//! These keys are private to the prepared body; they never enter the wire product.

use super::PreparedFunc;
use kagari_bytecode::word::{
    CompactOp, MAX_FUNCTION_WORDS, Opcode,
    read::{Dispatch, PreparedInstruction},
};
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

/// Specialize register binaries only. An immediate still needs decoding
/// from the signed C lane, even when its scalar operation is identical.
pub(super) fn prepare(
    record: &mut PreparedInstruction,
    op: ScalarOperation,
    sites: &mut Vec<ScalarOperation>,
) {
    match (record.opcode(), op) {
        (Opcode::NumericBinary, ScalarOperation::FloatAdd(FloatType::F64)) => {
            record.dispatch = Dispatch::AddF64
        }
        (Opcode::NumericBinary, ScalarOperation::FloatMul(FloatType::F64)) => {
            record.dispatch = Dispatch::MulF64
        }
        (Opcode::NumericBinary, ScalarOperation::FloatSub(FloatType::F64)) => {
            record.dispatch = Dispatch::SubF64
        }
        (Opcode::NumericBinary, ScalarOperation::FloatDiv(FloatType::F64)) => {
            record.dispatch = Dispatch::DivF64
        }
        _ => record.relocate_numeric(key(op, sites)),
    }
}

// Keep selection and execution in one list. Each direct arm passes a constant
// operation to the same evaluator as the general path.
macro_rules! direct_keys {
    ($($tag:literal => $name:ident = $operation:expr),+ $(,)?) => {
        $(
            const $name: ScalarOperation = $operation;
            const _: () = assert!($tag < INDEXED);
        )+

        // Use the same discriminants for Rust dispatch and the ARM64 leaf.
        // The linker selects the keys from verified operation contracts.
        pub(crate) mod keys {
            $(pub(crate) const $name: u32 = $tag;)+
        }

        fn key(op: ScalarOperation, sites: &mut Vec<ScalarOperation>) -> CompactOp {
            match op {
                $($name => CompactOp(keys::$name),)+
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
                Ok(match payload {
                    $(keys::$name => $name.evaluate(lhs, rhs, self.overflow)?,)+
                    _ => self.numeric_sites[(payload & !INDEXED) as usize].evaluate(lhs, rhs, self.overflow)?,
                })
            }
        }
    };
}

direct_keys! {
    0 => ADD_F32 = ScalarOperation::FloatAdd(FloatType::F32),
    1 => MUL_F32 = ScalarOperation::FloatMul(FloatType::F32),
    2 => ADD_U32 = ScalarOperation::Integer { domain: IntegerType::U32, op: IntegerBinaryOp::Add },
    3 => ADD_U64 = ScalarOperation::Integer { domain: IntegerType::U64, op: IntegerBinaryOp::Add },
    4 => DIV_I32 = ScalarOperation::Integer { domain: IntegerType::I32, op: IntegerBinaryOp::Div },
    5 => XOR_I32 = ScalarOperation::BitXor(IntegerType::I32),
    6 => SHL_I32 = ScalarOperation::Shift {
        kind: ShiftKind::Left(IntegerType::I32),
        count_domain: IntegerType::U32,
    },
    7 => SHR_I32 = ScalarOperation::Shift {
        kind: ShiftKind::Right(IntegerType::I32),
        count_domain: IntegerType::U32,
    },
    8 => GT_F64 = ScalarOperation::Compare {
        domain: ComparisonDomain::F64,
        condition: Comparison::Gt,
    },
    9 => LT_U64 = ScalarOperation::Compare {
        domain: ComparisonDomain::U64,
        condition: Comparison::Lt,
    },
    10 => EQ_F64 = ScalarOperation::Compare {
        domain: ComparisonDomain::F64,
        condition: Comparison::Eq,
    },
    11 => LT_F64 = ScalarOperation::Compare {
        domain: ComparisonDomain::F64,
        condition: Comparison::Lt,
    },
    12 => LE_F64 = ScalarOperation::Compare {
        domain: ComparisonDomain::F64,
        condition: Comparison::Le,
    },
    13 => I32_U64 = ScalarOperation::IntegerConvert {
        source: IntegerType::I32,
        target: IntegerType::U64,
    },
    14 => U32_U64 = ScalarOperation::IntegerConvert {
        source: IntegerType::U32,
        target: IntegerType::U64,
    },
    15 => U8_U64 = ScalarOperation::IntegerConvert {
        source: IntegerType::U8,
        target: IntegerType::U64,
    },
    16 => U64_U8 = ScalarOperation::IntegerConvert {
        source: IntegerType::U64,
        target: IntegerType::U8,
    },
    17 => EQ_U64 = ScalarOperation::Compare {
        domain: ComparisonDomain::U64,
        condition: Comparison::Eq,
    },
    18 => SUB_U64 = ScalarOperation::Integer { domain: IntegerType::U64, op: IntegerBinaryOp::Sub },
    19 => LE_U64 = ScalarOperation::Compare {
        domain: ComparisonDomain::U64,
        condition: Comparison::Le,
    },
    20 => GT_U64 = ScalarOperation::Compare {
        domain: ComparisonDomain::U64,
        condition: Comparison::Gt,
    },
    21 => GE_U64 = ScalarOperation::Compare {
        domain: ComparisonDomain::U64,
        condition: Comparison::Ge,
    },
    22 => NE_U64 = ScalarOperation::Compare {
        domain: ComparisonDomain::U64,
        condition: Comparison::NotEq,
    },
    23 => MUL_U64 = ScalarOperation::Integer { domain: IntegerType::U64, op: IntegerBinaryOp::Mul },
}
