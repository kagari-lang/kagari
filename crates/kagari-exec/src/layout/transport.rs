//! By-value execution carriers for verified nominal applications.
//! These describe transient results and arguments. Heap storage is separate.

use super::EnumLayout;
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
    /// A single scalar is grouped only when accompanied by a root.
    One([T; 1]),
    Two([T; 2]),
    Three([T; 3]),
}

impl<T> ScalarGroup<T> {
    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::One(values) => values,
            Self::Two(values) => values,
            Self::Three(values) => values,
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::One(values) => values,
            Self::Two(values) => values,
            Self::Three(values) => values,
        }
    }

    pub fn width(&self) -> usize {
        self.as_slice().len()
    }

    /// Public entry success publishes the complete shape after writing
    /// both banks. The low two bits give the number of scalar words.
    pub fn marker(&self, root: bool) -> u64 {
        self.width() as u64 | (u64::from(root) << 2)
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> ScalarGroup<U> {
        match self {
            Self::One(values) => ScalarGroup::One(values.map(f)),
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
    /// One integer and one opaque struct reference in separate banks.
    RootTuple {
        root_field: u16,
        scalar: BuiltinType,
    },
    /// Exactly two alternatives, one integer and one struct reference.
    RootEnum {
        root_tag: u16,
        scalar: BuiltinType,
    },
    /// The outer payload is itself a two-word enum. Only the inner
    /// declaration contains an integer. No recursive expansion is needed.
    Nested {
        outer: EnumTags,
        inner: WideEnum,
    },
}

// The scalar branch must have a checked, full bank representation.
// Struct handles always occupy a root and cannot be a transparent tuple,
// host proxy, inline enum, or a recursively expanded value.
fn split_fields(a: &Ty, b: &Ty) -> Option<(u16, BuiltinType)> {
    let (index, scalar) = match (a.kind(), b.kind()) {
        (TyKind::Struct(_), TyKind::Builtin(ty)) => (0, *ty),
        (TyKind::Builtin(ty), TyKind::Struct(_)) => (1, *ty),
        _ => return None,
    };
    scalar.integer_layout()?;
    Some((index, scalar))
}

impl GroupLayout {
    pub fn mixed_enum(layout: &EnumLayout) -> Option<Self> {
        let [a, b] = layout.variants.as_slice() else {
            return None;
        };
        let ([a], [b]) = (a.payload.as_slice(), b.payload.as_slice()) else {
            return None;
        };
        let (root_tag, scalar) = split_fields(a, b)?;
        Some(Self::RootEnum { root_tag, scalar })
    }

    /// A failed ordinal comparison selects a unique alternative only
    /// for a closed two-variant declaration.
    pub fn binary_enum(self) -> bool {
        match self {
            Self::RootEnum { .. } => true,
            Self::Enum(shape) => shape.tags.count == 2,
            Self::Nested { outer, .. } => outer.count == 2,
            Self::Tuple(_) | Self::RootTuple { .. } => false,
        }
    }

    pub fn has_root(self) -> bool {
        matches!(self, Self::RootEnum { .. } | Self::RootTuple { .. })
    }

    pub fn marker(self) -> u64 {
        self.types().marker(self.has_root())
    }

    /// Tuple members have already passed structural verification.
    /// A cell, reference or nested aggregate needs its own placement proof.
    pub fn tuple(fields: &[Ty]) -> Option<Self> {
        if let [a, b] = fields
            && let Some((root_field, scalar)) = split_fields(a, b)
        {
            return Some(Self::RootTuple { root_field, scalar });
        }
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
            Self::RootTuple { scalar, .. } => ScalarGroup::One([scalar]),
            Self::RootEnum { scalar, .. } => ScalarGroup::Two([BuiltinType::U64, scalar]),
            Self::Enum(shape) => ScalarGroup::Two([BuiltinType::U64, shape.integer]),
            Self::Nested { inner, .. } => {
                ScalarGroup::Three([BuiltinType::U64, BuiltinType::U64, inner.integer])
            }
        }
    }

    pub fn width(self) -> usize {
        self.types().width()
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

    /// Check the selected payload and the inactive zero representation.
    #[inline]
    pub fn valid(self, [tag, value]: [u64; 2]) -> bool {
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

    /// Check the tag domain before reading any active field.
    #[inline]
    pub fn active(self, tag: u64) -> Option<bool> {
        (tag < u64::from(self.count))
            .then(|| self.only.is_none_or(|ordinal| u64::from(ordinal) == tag))
    }
}
