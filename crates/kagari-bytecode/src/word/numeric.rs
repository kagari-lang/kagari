//! Compact scalar escape descriptors. The extension bytes are subop, input,
//! RHS/target, and reserved zero; exact register types are verified separately.

use super::{DecodeError, Opcode};
use kagari_exec::{
    numeric_exec::{
        NumericConversion, NumericOperation,
        payload::{ScalarBinaryOp, operation::ScalarOperation},
    },
    operations::BinaryOp,
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericOp {
    Neg(BuiltinType),
    Not,
    BitNot(BuiltinType),
    Convert(NumericConversion),
    Binary {
        op: NumericBinaryOp,
        input: BuiltinType,
        rhs: BuiltinType,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum NumericEvaluation {
    Scalar(ScalarOperation),
    NegateInteger(ScalarOperation),
    I32Remainder,
    U8Xor,
    U8ShrU32,
}

pub struct NumericContract {
    pub input: BuiltinType,
    pub rhs: Option<BuiltinType>,
    pub output: BuiltinType,
    pub evaluation: NumericEvaluation,
    pub can_trap: bool,
}

macro_rules! binary_subops {
    (shared { $($shared:ident = $shared_tag:literal),+ $(,)? }
     integer { $($integer:ident = $integer_tag:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum NumericBinaryOp {
            $($shared = $shared_tag,)+
            $($integer = $integer_tag,)+
        }

        impl NumericBinaryOp {
            fn from_tag(tag: u8) -> Option<Self> {
                match tag {
                    $($shared_tag => Some(Self::$shared),)+
                    $($integer_tag => Some(Self::$integer),)+
                    _ => None,
                }
            }

            pub fn from_binary(op: BinaryOp) -> Option<Self> {
                match op {
                    $(BinaryOp::$shared => Some(Self::$shared),)+
                    _ => None,
                }
            }

            fn scalar(self) -> Option<ScalarBinaryOp> {
                match self {
                    $(Self::$shared => Some(ScalarBinaryOp::$shared),)+
                    _ => None,
                }
            }
        }
    };
}

binary_subops! {
    shared {
        Add = 0, Sub = 1, Mul = 2, Div = 3, Rem = 4,
        Eq = 10, NotEq = 11, Lt = 12, Le = 13, Gt = 14, Ge = 15,
    }
    integer { BitAnd = 5, BitOr = 6, BitXor = 7, Shl = 8, Shr = 9 }
}

impl NumericBinaryOp {
    pub fn from_integer(op: IntegerOp) -> Option<Self> {
        Some(match op {
            IntegerOp::CheckedAdd => Self::Add,
            IntegerOp::CheckedSub => Self::Sub,
            IntegerOp::CheckedMul => Self::Mul,
            IntegerOp::CheckedDiv => Self::Div,
            IntegerOp::CheckedRem => Self::Rem,
            IntegerOp::BitAnd => Self::BitAnd,
            IntegerOp::BitOr => Self::BitOr,
            IntegerOp::BitXor => Self::BitXor,
            IntegerOp::Shl => Self::Shl,
            IntegerOp::Shr => Self::Shr,
            IntegerOp::BitNot => return None,
        })
    }

    fn integer(self) -> Option<IntegerOp> {
        Some(match self {
            Self::Add => IntegerOp::CheckedAdd,
            Self::Sub => IntegerOp::CheckedSub,
            Self::Mul => IntegerOp::CheckedMul,
            Self::Div => IntegerOp::CheckedDiv,
            Self::Rem => IntegerOp::CheckedRem,
            Self::BitAnd => IntegerOp::BitAnd,
            Self::BitOr => IntegerOp::BitOr,
            Self::BitXor => IntegerOp::BitXor,
            Self::Shl => IntegerOp::Shl,
            Self::Shr => IntegerOp::Shr,
            _ => return None,
        })
    }

    fn contract(self, input: BuiltinType, rhs: BuiltinType) -> Option<NumericContract> {
        if let Some(op) = self.integer()
            && input.integer_layout().is_some()
        {
            NumericOperation {
                op,
                input,
                rhs: Some(rhs),
            }
            .contract()?;
            let evaluation = match (op, input, rhs) {
                (IntegerOp::CheckedRem, BuiltinType::I32, BuiltinType::I32) => {
                    NumericEvaluation::I32Remainder
                }
                (IntegerOp::BitXor, BuiltinType::U8, BuiltinType::U8) => NumericEvaluation::U8Xor,
                (IntegerOp::Shr, BuiltinType::U8, BuiltinType::U32) => NumericEvaluation::U8ShrU32,
                _ => NumericEvaluation::Scalar(ScalarOperation::integer(op, input, Some(rhs))?),
            };
            return Some(NumericContract {
                input,
                rhs: Some(rhs),
                output: input,
                evaluation,
                can_trap: !matches!(op, IntegerOp::BitAnd | IntegerOp::BitOr | IntegerOp::BitXor),
            });
        }
        if input != rhs {
            return None;
        }
        // Narrow integers already carry sign- or zero-extended values. Verify
        // their exact slot types, but reuse the corresponding wider comparison.
        let domain = match input {
            BuiltinType::I8 | BuiltinType::I16 => BuiltinType::I32,
            BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32 => BuiltinType::I64,
            _ => input,
        };
        let operation = ScalarOperation::binary(self.scalar()?, domain)?;
        let output = if matches!(operation, ScalarOperation::Compare { .. }) {
            BuiltinType::Bool
        } else {
            input
        };
        Some(NumericContract {
            input,
            rhs: Some(rhs),
            output,
            evaluation: NumericEvaluation::Scalar(operation),
            can_trap: false,
        })
    }
}

impl NumericOp {
    pub fn opcode(self) -> Opcode {
        match self {
            Self::Neg(_) | Self::Not | Self::BitNot(_) => Opcode::NumericUnary,
            Self::Convert(_) => Opcode::NumericConvert,
            Self::Binary { .. } => Opcode::NumericBinary,
        }
    }

    /// Determine the exact slot contract and shared evaluator without source facts.
    pub fn contract(self) -> Option<NumericContract> {
        let (input, output, evaluation, can_trap) = match self {
            Self::Neg(input) => {
                if input.integer_layout().is_some_and(|(_, signed)| signed) {
                    let sub = ScalarOperation::integer(IntegerOp::CheckedSub, input, Some(input))?;
                    (input, input, NumericEvaluation::NegateInteger(sub), true)
                } else {
                    let neg = ScalarOperation::negation(input)?;
                    (input, input, NumericEvaluation::Scalar(neg), false)
                }
            }
            Self::Not => (
                BuiltinType::Bool,
                BuiltinType::Bool,
                NumericEvaluation::Scalar(ScalarOperation::BoolNot),
                false,
            ),
            Self::BitNot(input) => {
                let not = ScalarOperation::integer(IntegerOp::BitNot, input, None)?;
                (input, input, NumericEvaluation::Scalar(not), false)
            }
            Self::Convert(conversion) => {
                conversion.contract()?;
                let NumericConversion { source, target } = conversion;
                let convert = ScalarOperation::conversion(source, target)?;
                (source, target, NumericEvaluation::Scalar(convert), false)
            }
            Self::Binary { op, input, rhs } => return op.contract(input, rhs),
        };
        Some(NumericContract {
            input,
            rhs: None,
            output,
            evaluation,
            can_trap,
        })
    }

    pub(crate) fn extension_bits(self) -> Option<u32> {
        let bytes = match self {
            Self::Neg(input) => [0, type_tag(input)?, 0, 0],
            Self::Not => [1, 0, 0, 0],
            Self::BitNot(input) => [2, type_tag(input)?, 0, 0],
            Self::Convert(NumericConversion { source, target }) => {
                [0, type_tag(source)?, type_tag(target)?, 0]
            }
            Self::Binary { op, input, rhs } => [op as u8, type_tag(input)?, type_tag(rhs)?, 0],
        };
        Some(u32::from_le_bytes(bytes))
    }

    pub(super) fn from_extension(opcode: Opcode, bits: u32) -> Result<Self, DecodeError> {
        let [subop, input, rhs, reserved] = bits.to_le_bytes();
        if reserved != 0 || (opcode == Opcode::NumericUnary && rhs != 0) {
            return Err(DecodeError::ReservedExtensionBits { opcode });
        }
        let invalid = || DecodeError::InvalidFlags {
            opcode,
            flags: subop,
        };
        Ok(match (opcode, subop) {
            (Opcode::NumericUnary, 0) => Self::Neg(decode_type(opcode, input)?),
            (Opcode::NumericUnary, 1) if input == 0 => Self::Not,
            (Opcode::NumericUnary, 1) => return Err(DecodeError::ReservedExtensionBits { opcode }),
            (Opcode::NumericUnary, 2) => Self::BitNot(decode_type(opcode, input)?),
            (Opcode::NumericConvert, 0) => Self::Convert(NumericConversion {
                source: decode_type(opcode, input)?,
                target: decode_type(opcode, rhs)?,
            }),
            (Opcode::NumericBinary, _) => Self::Binary {
                op: NumericBinaryOp::from_tag(subop).ok_or_else(invalid)?,
                input: decode_type(opcode, input)?,
                rhs: decode_type(opcode, rhs)?,
            },
            _ => return Err(invalid()),
        })
    }
}

// Explicit Compact tags, independent of the declaration order of BuiltinType.
pub(super) const TYPES: [BuiltinType; 13] = [
    BuiltinType::Bool,
    BuiltinType::I8,
    BuiltinType::I16,
    BuiltinType::I32,
    BuiltinType::I64,
    BuiltinType::U8,
    BuiltinType::U16,
    BuiltinType::U32,
    BuiltinType::U64,
    BuiltinType::F32,
    BuiltinType::F64,
    BuiltinType::Char,
    BuiltinType::Unit,
];

pub(super) fn type_tag(ty: BuiltinType) -> Option<u8> {
    TYPES.iter().position(|&kind| kind == ty).map(|i| i as u8)
}

#[cfg(test)]
mod tests;

fn decode_type(opcode: Opcode, tag: u8) -> Result<BuiltinType, DecodeError> {
    TYPES
        .get(usize::from(tag))
        .copied()
        .ok_or(DecodeError::InvalidFlags { opcode, flags: tag })
}
