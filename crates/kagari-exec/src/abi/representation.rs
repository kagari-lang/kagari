//! Physical slots and their mapping from checked semantic types.
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueType {
    /// No runtime value can inhabit this representation.
    Never,
    #[default]
    Unit,
    Bool,
    I32,
    I64,
    U64,
    F32,
    F64,
    Str,
    // Execution-layer reference to a heap-backed runtime object. This is intentionally
    // broader than concrete semantic types and covers tuples, arrays, structs, enums, and
    // future runtime-managed objects such as closures or reflected values.
    HeapObject,
    HostHandle,
    /// Open representation in declaration-owned enum layout templates. A closed
    /// application supplies the payload representation before use in execution.
    Generic,
    /// A Unicode scalar carried in the scalar bank, never a numeric alias.
    Char,
}

impl ValueType {
    pub fn may_contain_gc_reference(self) -> bool {
        matches!(self, Self::HeapObject | Self::Generic)
    }
}

/// Physical slots preserve the existing numeric representation policy.
pub fn builtin_representation(ty: BuiltinType) -> ValueType {
    match ty {
        BuiltinType::Never => ValueType::Never,
        BuiltinType::Unit => ValueType::Unit,
        BuiltinType::Bool => ValueType::Bool,
        BuiltinType::I8 | BuiltinType::I16 | BuiltinType::I32 => ValueType::I32,
        BuiltinType::I64 | BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32 => ValueType::I64,
        BuiltinType::U64 => ValueType::U64,
        BuiltinType::F32 => ValueType::F32,
        BuiltinType::F64 => ValueType::F64,
        BuiltinType::String => ValueType::Str,
        BuiltinType::Char => ValueType::Char,
    }
}

/// Is this a canonical scalar bank word for the exact builtin domain?
/// Signed integers extend their sign, f32 occupies only the low word and
/// every IEEE encoding is preserved, including signed zeros and NaNs.
#[inline]
pub fn valid_scalar_bits(ty: BuiltinType, bits: u64) -> bool {
    match ty {
        BuiltinType::Unit => bits == 0,
        BuiltinType::Bool => bits <= 1,
        BuiltinType::Char => u32::try_from(bits).ok().and_then(char::from_u32).is_some(),
        BuiltinType::F32 => u32::try_from(bits).is_ok(),
        BuiltinType::F64 | BuiltinType::I64 | BuiltinType::U64 => true,
        _ => ty.integer_bounds().is_some_and(|(min, max)| {
            let value = if min < 0 {
                i128::from(bits as i64)
            } else {
                i128::from(bits)
            };
            (min..=max).contains(&value)
        }),
    }
}

/// Lower a semantic type to the physical slot required by checked execution.
pub fn semantic_representation(ty: &Ty) -> ValueType {
    match ty.kind() {
        TyKind::Host(_) => ValueType::HostHandle,
        TyKind::Builtin(ty) => builtin_representation(*ty),
        TyKind::Parameter(_) | TyKind::Projection { .. } | TyKind::SelfType(_) => {
            ValueType::Generic
        }
        _ => ValueType::HeapObject,
    }
}

/// Verified references that cannot expose a Host proxy to ordinary storage.
/// Direct enums independently require non-null, non-tuple object carriers.
/// An interface or closure stops this check, but not a retention walk.
pub fn opaque_storage_reference(ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Struct(_)
        | TyKind::Array(_)
        | TyKind::Builtin(BuiltinType::String)
        | TyKind::Enum(_)
        | TyKind::NativeObject(_)
        | TyKind::Function { .. }
        | TyKind::Trait(_) => true,
        TyKind::Tuple(items) => items.iter().all(|item| {
            matches!(item.kind(), TyKind::Builtin(_)) || opaque_storage_reference(item)
        }),
        _ => false,
    }
}

/// Local value or heap cell with its exact semantic value/payload type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SlotType {
    Value(Ty),
    Cell(Ty),
}

impl SlotType {
    /// Declared type of a value or the mutable payload of a cell.
    pub fn semantic_type(&self) -> &Ty {
        match self {
            Self::Value(ty) | Self::Cell(ty) => ty,
        }
    }

    /// Only a direct array value admits array access through this local.
    pub fn array_element(&self) -> Option<&Ty> {
        match self {
            Self::Value(ty) if let TyKind::Array(element) = ty.kind() => Some(element),
            _ => None,
        }
    }

    /// Cells always occupy the root bank, including scalar cells.
    pub fn bank(&self) -> SlotBank {
        match self {
            Self::Value(ty) => SlotBank::for_value(ty),
            Self::Cell(_) => SlotBank::Ref,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SlotBank {
    Ref,
    Scalar,
}

impl SlotBank {
    /// Classifies semantic values for the dual-bank frame ABI. Unit can occupy
    /// a scalar slot even though a Unit return has no destination. Non-builtin
    /// values use the managed bank, including enums the runtime stores inline.
    /// Classification does not establish executability or object allocation.
    pub fn for_value(ty: &Ty) -> Self {
        match ty.kind() {
            TyKind::Builtin(builtin) if *builtin != BuiltinType::String => Self::Scalar,
            _ => Self::Ref,
        }
    }
}
