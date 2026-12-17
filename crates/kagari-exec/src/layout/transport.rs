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
    /// The widest payload is a two-word enum. All integer fields
    /// occupy the last lane, including a direct scalar alternative.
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
        // A scalar sibling shares the child's integer lane. Preserve the
        // declared domain even though i64 and u64 use the same storage.
        if let [a, b] = layout.variants.as_slice()
            && let ([a], [b]) = (a.payload.as_slice(), b.payload.as_slice())
        {
            cancel.check()?;
            let sibling = match (a.kind(), b.kind()) {
                (TyKind::Builtin(ty), _) => Some((1, *ty, b)),
                (_, TyKind::Builtin(ty)) => Some((0, *ty, a)),
                _ => None,
            };
            if let Some((tag, scalar, nested)) = sibling
                && let Some(inner) = child(nested)
                && scalar == inner.integer
            {
                let outer = EnumTags {
                    count: 2,
                    fields: Fields::WithInteger(tag),
                };
                return Ok(Some(Self::Nested { outer, inner }));
            }
        }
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
        Ok(EnumTags::derive(layout, Self::integer, cancel)?
            .map(|(tags, integer)| Self { tags, integer }))
    }

    pub(super) fn integer(ty: &Ty) -> Option<BuiltinType> {
        match ty.kind() {
            TyKind::Builtin(ty @ (BuiltinType::I64 | BuiltinType::U64)) => Some(*ty),
            _ => None,
        }
    }

    /// Restore the transient shape. A missing ordinal means every case carries data.
    pub(super) fn stored(count: u32, tag: Option<u16>, signed: bool) -> Self {
        Self {
            tags: EnumTags {
                count,
                fields: tag.map_or(Fields::All, |tag| Fields::single_payload(count, tag)),
            },
            integer: if signed {
                BuiltinType::I64
            } else {
                BuiltinType::U64
            },
        }
    }

    /// Whether the validated alternative carries an integer, including zero.
    pub fn has_payload(self, tag: u16) -> bool {
        self.tags.active(u64::from(tag)) == Some(true)
    }

    /// Check the selected payload and the inactive zero representation.
    #[inline]
    pub fn valid(self, [tag, value]: [u64; 2]) -> bool {
        self.tags
            .active(tag)
            .is_some_and(|active| active || value == 0)
    }
}

/// Keep the ordinal bound separate from the full-width user payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumTags {
    count: u32,
    fields: Fields,
}

/// The stored ordinal identifies the widest alternative. An uninhabited
/// sibling has no valid encoding, even with all inactive lanes cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fields {
    All,
    WithEmpty(u16),
    WithNever(u16),
    WithInteger(u16),
}

impl Fields {
    fn single_payload(count: u32, tag: u16) -> Self {
        debug_assert!(u32::from(tag) < count);
        if count == 1 {
            Self::All
        } else {
            Self::WithEmpty(tag)
        }
    }
}

impl EnumTags {
    fn derive<T: Copy + Eq>(
        layout: &EnumLayout,
        field: impl Fn(&Ty) -> Option<T>,
        cancel: &CancellationToken,
    ) -> Result<Option<(Self, T)>, Cancelled> {
        let mut shape = None;
        let mut populated = 0;
        let mut impossible = 0;
        let mut last = 0;
        for (index, variant) in layout.variants.iter().enumerate() {
            cancel.check()?;
            match variant.payload.as_slice() {
                [] => {}
                [ty] if ty.is_never() => impossible += 1,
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
        let fields = if populated == 1 {
            let Ok(last) = u16::try_from(last) else {
                return Ok(None);
            };
            match impossible {
                0 => Fields::single_payload(count as u32, last),
                n if n + 1 == count => Fields::WithNever(last),
                _ => return Ok(None),
            }
        } else if populated == count {
            Fields::All
        } else {
            return Ok(None);
        };
        Ok(Some((
            Self {
                count: count as u32,
                fields,
            },
            shape,
        )))
    }

    /// Width of the selected outer payload, excluding its ordinal.
    /// A single integer is right-aligned after a zero child tag.
    #[inline]
    pub fn nested_width(self, tag: u64) -> Option<u16> {
        Some(if self.active(tag)? {
            2
        } else {
            u16::from(matches!(self.fields, Fields::WithInteger(_)))
        })
    }

    #[inline]
    fn active(self, tag: u64) -> Option<bool> {
        if tag >= u64::from(self.count) {
            return None;
        }
        match self.fields {
            Fields::All => Some(true),
            Fields::WithEmpty(full) | Fields::WithInteger(full) => Some(tag == u64::from(full)),
            Fields::WithNever(full) => (tag == u64::from(full)).then_some(true),
        }
    }
}
