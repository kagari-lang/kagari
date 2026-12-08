//! Canonical hash atoms shared by the two execution representations.

use std::{
    borrow::Cow,
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

use kagari_base::identity::definition::DefinitionId;
use kagari_exec::abi::representation::ValueType;
use kagari_types::ty::Ty;

use crate::host::HostRegistryId;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Part<'a> {
    Unit,
    Bool(bool),
    Char(char),
    I32(i32),
    I64(i64),
    U64(u64),
    Str(Cow<'a, str>),
    Tuple(usize),
    DeclaredEnum(HostRegistryId, DefinitionId, Vec<Ty>, DefinitionId),
}

impl Part<'_> {
    pub(crate) fn scalar(kind: ValueType, bits: u64) -> Option<Self> {
        Some(match kind {
            ValueType::Unit => Self::Unit,
            ValueType::Bool => Self::Bool(bits != 0),
            ValueType::Char => Self::Char(u32::try_from(bits).ok().and_then(char::from_u32)?),
            ValueType::I32 => Self::I32(bits as i32),
            ValueType::I64 => Self::I64(bits as i64),
            ValueType::U64 => Self::U64(bits),
            _ => return None,
        })
    }
}

pub(crate) fn single(part: Part<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    [part].as_slice().hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn structural(parts: usize) -> DefaultHasher {
    let mut hasher = DefaultHasher::new();
    // The slice Hash implementation always prefixes the flattened atom count.
    parts.hash(&mut hasher);
    hasher
}
