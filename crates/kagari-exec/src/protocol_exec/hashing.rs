//! Canonical Hash atoms shared by checked execution and native scalar leaves.
//! Both paths preserve the discriminant, carrier width and flattened count.
use crate::abi::representation::ValueType;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

/// Infallible hash inputs. The native leaf consumes a tag and bits as two
/// full words. Character decoding can fail and stays on the effect path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum ScalarHash {
    Unit,
    Bool,
    I32,
    I64,
    U64,
}

impl ScalarHash {
    #[inline]
    pub fn for_slot(ty: ValueType) -> Option<Self> {
        Some(match ty {
            ValueType::Unit => Self::Unit,
            ValueType::Bool => Self::Bool,
            ValueType::I32 => Self::I32,
            ValueType::I64 => Self::I64,
            ValueType::U64 => Self::U64,
            _ => return None,
        })
    }

    /// This leaf cannot allocate, fail, reenter or observe execution state.
    pub(crate) extern "C" fn compute(self, bits: u64) -> u64 {
        single(Part::from_bits(self, bits))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Part<'a> {
    Unit,
    Bool(bool),
    Char(char),
    I32(i32),
    I64(i64),
    U64(u64),
    Str(&'a str),
    Tuple(usize),
}

impl Part<'_> {
    pub fn scalar(kind: ValueType, bits: u64) -> Option<Self> {
        if kind == ValueType::Char {
            return char::from_u32(u32::try_from(bits).ok()?).map(Self::Char);
        }
        Some(Self::from_bits(ScalarHash::for_slot(kind)?, bits))
    }

    fn from_bits(kind: ScalarHash, bits: u64) -> Self {
        match kind {
            ScalarHash::Unit => Self::Unit,
            ScalarHash::Bool => Self::Bool(bits != 0),
            ScalarHash::I32 => Self::I32(bits as i32),
            ScalarHash::I64 => Self::I64(bits as i64),
            ScalarHash::U64 => Self::U64(bits),
        }
    }
}

pub fn single(part: Part<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    [part].as_slice().hash(&mut hasher);
    hasher.finish()
}

pub fn structural(parts: usize) -> DefaultHasher {
    let mut hasher = DefaultHasher::new();
    // The slice Hash implementation always prefixes the flattened atom count.
    parts.hash(&mut hasher);
    hasher
}
