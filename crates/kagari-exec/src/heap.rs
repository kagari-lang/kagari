//! In-process storage contract for non-collecting managed accesses.
//! Runtime checks the offsets against its physical structs. Portable
//! artifacts never contain a native pointer or a physical displacement.

use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

/// Common header on the supported little-endian 64-bit native targets.
pub const HEADER: i32 = 8;
/// Scalar product arrays add one word for stride and vacancy policy.
pub const PRODUCT_DATA: i32 = HEADER + 8;
pub const FLAGS: usize = 0;
pub const KIND: usize = 1;
pub const TAG: usize = 2;
pub const AUX: usize = 4;
pub const FIELDS: u8 = 0;
pub const ARRAY: u8 = 1;
pub const STRING: u8 = 4;
pub const INTERFACE: u8 = 5;
pub const INTERFACE_SCALAR: u16 = 1;
pub const TEXT_BATCH_BYTES: usize = 4096;
/// Immutable flat strings indexed by ASCII byte, followed by the empty string.
pub const EMPTY_LITERAL: usize = 128;
pub const SHORT_LITERAL_STRIDE: usize = 12;
/// Every queued old parent has this bit until the consuming stop.
pub const REMEMBERED: u8 = 1 << 0;
/// Writes still need work on a clean old parent or a queued carded array.
pub const BARRIER: u8 = 1 << 1;
/// Either bit denotes an old object. Fresh slots have neither.
pub const OLD: u8 = BARRIER | REMEMBERED;
pub const LARGE: u8 = 1 << 2;
pub const IMMORTAL: u8 = 1 << 3;
pub const TUPLE: u8 = 1 << 4;
/// A struct's tag records its allocation epoch, independent of field layout.
pub const STRUCT: u8 = 1 << 5;
/// Reference arrays of at least 64 slots append one byte per 64 physical slots.
pub const CARD_SHIFT: u32 = 6;
pub const INLINE: usize = 1;
pub const HAS_PAYLOAD: usize = 1 << 1;
pub const TAG_SHIFT: u32 = 2;
// Keep the sign bit of the 33-bit payload at the top of the word. The extra
// bit distinguishes a sign-extended negative i32 from the same low u32 bits.
pub const PAYLOAD_SHIFT: u32 = u64::BITS - 33;

/// Stored in the array header, never serialized as executable type evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ArrayKind {
    Never,
    Unit,
    Bool,
    Char,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Ref,
    /// Eight unaligned payload bytes and one occupied tag byte. No roots.
    Wide,
    /// Per-application stride and optional occupancy data in the array tail.
    Product,
}

impl ArrayKind {
    pub fn for_element(element: &Ty) -> Self {
        let TyKind::Builtin(builtin) = element.kind() else {
            return Self::Ref;
        };
        match builtin {
            BuiltinType::Never => Self::Never,
            BuiltinType::Unit => Self::Unit,
            BuiltinType::Bool => Self::Bool,
            BuiltinType::Char => Self::Char,
            BuiltinType::I8 => Self::I8,
            BuiltinType::I16 => Self::I16,
            BuiltinType::I32 => Self::I32,
            BuiltinType::I64 => Self::I64,
            BuiltinType::U8 => Self::U8,
            BuiltinType::U16 => Self::U16,
            BuiltinType::U32 => Self::U32,
            BuiltinType::U64 => Self::U64,
            BuiltinType::F32 => Self::F32,
            BuiltinType::F64 => Self::F64,
            BuiltinType::String => Self::Ref,
        }
    }

    pub fn width(self) -> usize {
        match self {
            Self::Never | Self::Unit => 0,
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::Char | Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
            Self::Ref => size_of::<usize>(),
            Self::Wide => 9,
            Self::Product => panic!("product width requires the installed stride"),
        }
    }

    pub fn signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }
}
