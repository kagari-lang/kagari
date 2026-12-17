//! By-value execution carriers for verified nominal applications.
//! These describe transient results and arguments. Heap storage is separate.

use super::EnumLayout;
use crate::abi::representation::valid_scalar_bits;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

/// One complete scalar group at the current transport bound. Its width
/// travels with the value, including when the elements are SSA names and
/// no longer consecutive. Ordinary scalar slots need no group descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarGroup<T> {
    Two([T; 2]),
    Three([T; 3]),
}

impl<T> ScalarGroup<T> {
    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Two(values) => values,
            Self::Three(values) => values,
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Two(values) => values,
            Self::Three(values) => values,
        }
    }

    pub fn width(&self) -> usize {
        self.as_slice().len()
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> ScalarGroup<U> {
        match self {
            Self::Two(values) => ScalarGroup::Two(values.map(f)),
            Self::Three(values) => ScalarGroup::Three(values.map(f)),
        }
    }
}

/// Closed logical type and component order for a transient value.
/// The tuple fields are in declaration order. The enum begins with a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupLayout {
    Tuple(ScalarGroup<BuiltinType>),
    Enum(WideEnum),
    /// The outer payload is itself a two-word enum. Only the inner
    /// declaration contains an integer. No recursive expansion is needed.
    Nested {
        outer: EnumTags,
        inner: WideEnum,
    },
}

impl GroupLayout {
    /// Tuple members have already passed structural verification.
    /// A cell, reference or nested aggregate needs its own placement proof.
    pub fn tuple(fields: &[Ty]) -> Option<Self> {
        let scalar = |ty: &Ty| match ty.kind() {
            TyKind::Builtin(BuiltinType::String | BuiltinType::Never) => None,
            TyKind::Builtin(ty) => Some(*ty),
            _ => None,
        };
        Some(Self::Tuple(match fields {
            [a, b] => ScalarGroup::Two([scalar(a)?, scalar(b)?]),
            [a, b, c] => ScalarGroup::Three([scalar(a)?, scalar(b)?, scalar(c)?]),
            _ => return None,
        }))
    }

    /// Compose exactly one known two-word child below a tag. Every
    /// deeper or recursive edge exceeds the three-word transport budget.
    pub fn nested(
        layout: &EnumLayout,
        child: impl Fn(&Ty) -> Option<WideEnum>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        Ok(EnumTags::derive(layout, child, cancel)?
            .map(|(outer, inner)| Self::Nested { outer, inner }))
    }

    pub fn types(self) -> ScalarGroup<BuiltinType> {
        match self {
            Self::Tuple(fields) => fields,
            Self::Enum(shape) => ScalarGroup::Two([BuiltinType::U64, shape.integer]),
            Self::Nested { inner, .. } => {
                ScalarGroup::Three([BuiltinType::U64, BuiltinType::U64, inner.integer])
            }
        }
    }

    pub fn width(self) -> usize {
        self.types().width()
    }

    /// Check the complete value at the start of a bank or native result
    /// area. No component beyond the declared width belongs to this value.
    #[inline]
    pub fn read(self, src: &[u64]) -> Option<ScalarGroup<u64>> {
        Some(match self {
            Self::Enum(shape) => {
                let pair = *src.first_chunk()?;
                if !shape.valid(pair) {
                    return None;
                }
                ScalarGroup::Two(pair)
            }
            Self::Nested { outer, inner } => {
                let words @ [tag, child, bits] = *src.first_chunk()?;
                let active = outer.active(tag)?;
                let valid = if active {
                    inner.valid([child, bits])
                } else {
                    child == 0 && bits == 0
                };
                if !valid {
                    return None;
                }
                ScalarGroup::Three(words)
            }
            Self::Tuple(fields) => {
                let words = match fields {
                    ScalarGroup::Two(_) => ScalarGroup::Two(*src.first_chunk()?),
                    ScalarGroup::Three(_) => ScalarGroup::Three(*src.first_chunk()?),
                };
                for (&ty, &bits) in fields.as_slice().iter().zip(words.as_slice()) {
                    if !valid_scalar_bits(ty, bits) {
                        return None;
                    }
                }
                words
            }
        })
    }
}

/// A scalar ordinal and a full-width integer payload. The payload is
/// zero whenever the active variant has no field. Every bit pattern,
/// including zero, remains available to an inhabited integer field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WideEnum {
    tags: EnumTags,
    integer: BuiltinType,
}

impl WideEnum {
    /// All inhabited fields must use the same full-width integer domain.
    pub fn derive(
        layout: &EnumLayout,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let wide = |ty: &Ty| match ty.kind() {
            TyKind::Builtin(ty @ (BuiltinType::I64 | BuiltinType::U64)) => Some(*ty),
            _ => None,
        };
        Ok(EnumTags::derive(layout, wide, cancel)?.map(|(tags, integer)| Self { tags, integer }))
    }

    /// Whether the validated alternative carries an integer, including zero.
    pub fn has_payload(self, tag: u16) -> bool {
        self.tags.has_payload(tag)
    }

    fn valid(self, [tag, value]: [u64; 2]) -> bool {
        self.tags
            .active(tag)
            .is_some_and(|active| active || value == 0)
    }
}

/// All alternatives carry the same shape, or only one carries it.
/// Keep the ordinal bound separate from the full-width user payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumTags {
    count: u32,
    only: Option<u16>,
}

impl EnumTags {
    fn derive<T: Copy + Eq>(
        layout: &EnumLayout,
        field: impl Fn(&Ty) -> Option<T>,
        cancel: &CancellationToken,
    ) -> Result<Option<(Self, T)>, Cancelled> {
        let mut shape = None;
        let mut populated = 0;
        let mut last = 0;
        for (index, variant) in layout.variants.iter().enumerate() {
            cancel.check()?;
            match variant.payload.as_slice() {
                [] => {}
                [ty] => {
                    let Some(ty) = field(ty) else {
                        return Ok(None);
                    };
                    if shape.replace(ty).is_some_and(|prior| prior != ty) {
                        return Ok(None);
                    }
                    populated += 1;
                    last = index;
                }
                _ => return Ok(None),
            }
        }
        let Some(shape) = shape else {
            return Ok(None);
        };
        let count = layout.variants.len();
        let only = if populated == count {
            None
        } else if populated == 1 {
            let Ok(last) = u16::try_from(last) else {
                return Ok(None);
            };
            Some(last)
        } else {
            return Ok(None);
        };
        Ok(Some((
            Self {
                count: count as u32,
                only,
            },
            shape,
        )))
    }

    /// The ordinal has already passed layout validation.
    pub fn has_payload(self, tag: u16) -> bool {
        self.only.is_none_or(|ordinal| ordinal == tag)
    }

    fn active(self, tag: u64) -> Option<bool> {
        (tag < u64::from(self.count))
            .then(|| self.only.is_none_or(|ordinal| u64::from(ordinal) == tag))
    }
}
