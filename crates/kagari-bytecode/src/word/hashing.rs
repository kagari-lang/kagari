//! Exact input shapes for Compact's structural hash leaf and member fold.

use super::numeric::{TYPES, type_tag};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

const STRING: u32 = TYPES.len() as u32;
const MEMBERS: u32 = STRING + 1;

#[derive(Clone, Copy)]
pub enum HashInput {
    Scalar(BuiltinType),
    String,
    Tuple,
}

impl HashInput {
    pub fn of(ty: &Ty) -> Option<Self> {
        match ty.kind() {
            TyKind::Builtin(BuiltinType::String) => Some(Self::String),
            TyKind::Builtin(ty) if hash_scalar(*ty) => Some(Self::Scalar(*ty)),
            TyKind::Tuple(_) if Self::tuple_parts(ty).is_some() => Some(Self::Tuple),
            _ => None,
        }
    }

    pub fn encode(self) -> Option<u32> {
        Some(match self {
            Self::Scalar(ty) if hash_scalar(ty) => u32::from(type_tag(ty)?),
            Self::Scalar(_) => return None,
            Self::String => STRING,
            Self::Tuple => MEMBERS,
        })
    }

    pub fn decode(mode: u32) -> Option<Self> {
        match mode {
            STRING => Some(Self::String),
            MEMBERS => Some(Self::Tuple),
            tag => TYPES
                .get(tag as usize)
                .copied()
                .filter(|ty| hash_scalar(*ty))
                .map(Self::Scalar),
        }
    }

    /// Count the canonical atoms of a closed tuple of primitive values.
    pub fn tuple_parts(ty: &Ty) -> Option<usize> {
        const MAX_PARTS: usize = 65_536;
        if !matches!(ty.kind(), TyKind::Tuple(_)) {
            return None;
        }
        let mut pending = vec![ty];
        let mut count = 0;
        while let Some(ty) = pending.pop() {
            count += 1;
            match ty.kind() {
                TyKind::Tuple(fields) => {
                    if fields.len() + pending.len() + count > MAX_PARTS {
                        return None;
                    }
                    pending.extend(fields);
                }
                TyKind::Builtin(ty) if *ty == BuiltinType::String || hash_scalar(*ty) => {}
                _ => return None,
            }
        }
        Some(count)
    }
}

fn hash_scalar(ty: BuiltinType) -> bool {
    ty.integer_layout().is_some()
        || matches!(
            ty,
            BuiltinType::Unit | BuiltinType::Bool | BuiltinType::Char
        )
}
