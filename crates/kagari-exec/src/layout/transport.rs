//! By-value execution carriers for verified nominal applications.
//! These describe transient results and arguments. Heap storage is separate.

use super::logical::{Applications, Case, Component, Kind, Value};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind, substitution::MAX_TYPE_DEPTH},
};

const GROUP_WORDS: usize = 3;

/// One complete scalar group at the current transport bound. Its width
/// travels with the value, including when the elements are SSA names and
/// no longer consecutive. Ordinary scalar slots need no group descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarGroup<T> {
    /// A scalar wrapper or the scalar lane of a mixed tuple.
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
    /// Scalar leaves of a nominal value, in declaration order.
    Product(ScalarGroup<BuiltinType>),
    Enum(WideEnum),
    /// One empty alternative and one single-word value struct. The managed
    /// payload is an edge, unlike the scalar tail of a wide integer enum.
    ProductEnum {
        product_tag: u16,
        scalar: BuiltinType,
    },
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

/// A transport decision never changes the underlying application.
/// Current private entries have one root lane and up to three words total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Managed {
    NoLayout,
    NoBinding,
    WordBudget,
    RootCapacity,
    NoCarrier,
    FrameBudget,
}

/// Nested products carry the proven depth so parents never expand a shared subtree.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Carrier {
    Direct(Result<GroupLayout, Managed>),
    NestedProduct(ScalarGroup<BuiltinType>, usize),
}

impl Carrier {
    pub(super) fn select(value: &Value) -> Self {
        Self::Direct(Applications::direct_carrier(value))
    }

    pub(super) fn get(&self) -> Result<GroupLayout, Managed> {
        match self {
            Self::Direct(shape) => *shape,
            Self::NestedProduct(types, _) => Ok(GroupLayout::Product(*types)),
        }
    }
}

impl Applications {
    /// Bind once in the owning image, after deriving struct storage and before
    /// selecting any VM homes or machine groups. `inline` proves the complete
    /// scalar tail for this exact application, not the array element stride.
    pub fn bind_products(
        &mut self,
        inline: impl Fn(&Ty, &Case) -> bool,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for i in 0..self.ordered.len() {
            cancel.check()?;
            let row = &self.ordered[i];
            let value = &row.value;
            if value.kind == Kind::Product
                && row.carrier.get() == Err(Managed::NoCarrier)
                && value.demand.roots == 0
                && value.demand.scalars != 0
                && value.cases[0].inhabited()
                && value.cases[0].fields.len() <= GROUP_WORDS
                && inline(&row.ty, &value.cases[0])
                && let Some((types, depth)) = self.product_fields(&value.cases[0])
            {
                self.ordered[i].carrier = Carrier::NestedProduct(types, depth);
            }
        }
        Ok(())
    }

    // Each child has already been selected in postorder. Never walk the
    // expanded field tree, including shared or zero-word subtrees.
    fn product_fields(&self, case: &Case) -> Option<(ScalarGroup<BuiltinType>, usize)> {
        let mut words = [BuiltinType::Unit; GROUP_WORDS];
        let mut depth = 1;
        for field in &case.fields {
            let (types, child_depth) = match field.kind {
                Kind::Scalar(ty) => (ScalarGroup::One([ty]), 0),
                Kind::Product => match &self.row(&field.ty)?.carrier {
                    Carrier::Direct(Ok(GroupLayout::Product(types))) => (*types, 1),
                    Carrier::NestedProduct(types, depth) => (*types, *depth),
                    _ => return None,
                },
                _ => return None,
            };
            if child_depth >= MAX_TYPE_DEPTH {
                return None;
            }
            depth = depth.max(child_depth + 1);
            let first = field.first.scalars;
            words[first..first + types.width()].copy_from_slice(types.as_slice());
        }
        let types = match &words[..case.demand.scalars] {
            [a] => ScalarGroup::One([*a]),
            [a, b] => ScalarGroup::Two([*a, *b]),
            [a, b, c] => ScalarGroup::Three([*a, *b, *c]),
            _ => return None,
        };
        Some((types, depth))
    }

    /// Request a native transport after binding, before reserving the
    /// aggregate's frame window. Managed callers retain the full layout.
    pub fn transport(
        &self,
        ty: &Ty,
        bound: bool,
        available: usize,
    ) -> Result<GroupLayout, Managed> {
        let row = self.row(ty).ok_or(Managed::NoLayout)?;
        if !bound {
            return Err(Managed::NoBinding);
        }
        let shape = row.carrier.get()?;
        if shape.width() > available {
            return Err(Managed::FrameBudget);
        }
        Ok(shape)
    }

    fn direct_carrier(value: &Value) -> Result<GroupLayout, Managed> {
        if value.demand.words() > GROUP_WORDS {
            return Err(Managed::WordBudget);
        }
        if value.demand.roots > 1 {
            return Err(Managed::RootCapacity);
        }
        match value.kind {
            Kind::Tuple | Kind::Product => GroupLayout::fields(&value.cases[0].fields, value.kind),
            Kind::Enum => GroupLayout::mixed_enum(value)
                .or_else(|| WideEnum::derive(value).map(GroupLayout::Enum)),
            _ => None,
        }
        .ok_or(Managed::NoCarrier)
    }

    // A back edge through an impossible alternative can leave a legal
    // integer child later in postorder. Only direct carriers can be
    // children, so one pass over the complete index suffices.
    pub(super) fn bind_nested(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        for i in 0..self.ordered.len() {
            cancel.check()?;
            let row = &self.ordered[i];
            if row.value.kind == Kind::Enum
                && row.carrier.get() == Err(Managed::NoCarrier)
                && let Some(group) = self.product_enum(&row.value).or_else(|| {
                    GroupLayout::nested(&row.value, |ty| match self.row(ty)?.carrier.get() {
                        Ok(GroupLayout::Enum(inner)) => Some(inner),
                        _ => None,
                    })
                })
            {
                self.ordered[i].carrier = Carrier::Direct(Ok(group));
            }
        }
        Ok(())
    }

    fn product_enum(&self, value: &Value) -> Option<GroupLayout> {
        let [a, b] = value.cases.as_ref() else {
            return None;
        };
        let (product_tag, field) = match (a.fields.as_ref(), b.fields.as_ref()) {
            ([field], []) if field.kind == Kind::Product => (0, field),
            ([], [field]) if field.kind == Kind::Product => (1, field),
            _ => return None,
        };
        // Only direct products are bound at this point. Keep the existing
        // full-width integer projection domain without granting a storage niche.
        let GroupLayout::Product(ScalarGroup::One(
            [scalar @ (BuiltinType::I64 | BuiltinType::U64)],
        )) = self.row(&field.ty)?.carrier.get().ok()?
        else {
            return None;
        };
        Some(GroupLayout::ProductEnum {
            product_tag,
            scalar,
        })
    }
}

fn split_fields(a: &Component, b: &Component) -> Option<(u16, BuiltinType)> {
    let (index, root, scalar) = match (a.kind, b.kind) {
        (Kind::Reference, Kind::Scalar(s)) => (0, a, s),
        (Kind::Scalar(s), Kind::Reference) => (1, b, s),
        _ => return None,
    };
    scalar.integer_layout()?;
    matches!(root.ty.kind(), TyKind::Struct(_)).then_some((index, scalar))
}

impl GroupLayout {
    fn mixed_enum(layout: &Value) -> Option<Self> {
        let [a, b] = layout.cases.as_ref() else {
            return None;
        };
        let ([a], [b]) = (a.fields.as_ref(), b.fields.as_ref()) else {
            return None;
        };
        let (root_tag, scalar) = split_fields(a, b)?;
        Some(Self::RootEnum { root_tag, scalar })
    }

    /// A failed ordinal comparison selects a unique alternative only
    /// for a closed two-variant declaration.
    pub fn binary_enum(self) -> bool {
        match self {
            Self::RootEnum { .. } | Self::ProductEnum { .. } => true,
            Self::Enum(shape) => shape.tags.count == 2,
            Self::Nested { outer, .. } => outer.count == 2,
            Self::Tuple(_) | Self::Product(_) | Self::RootTuple { .. } => false,
        }
    }

    /// The complete grouped child of a reference payload, excluding the
    /// enclosing tag. Empty, scalar and ordinary root alternatives have none.
    pub fn payload_group(self, tag: u32) -> Option<Self> {
        match self {
            Self::ProductEnum {
                product_tag,
                scalar,
            } if tag == u32::from(product_tag) => Some(Self::Product(ScalarGroup::One([scalar]))),
            Self::Nested { outer, inner } if outer.nested_width(u64::from(tag)) == Some(2) => {
                Some(Self::Enum(inner))
            }
            _ => None,
        }
    }

    pub fn has_root(self) -> bool {
        matches!(self, Self::RootEnum { .. } | Self::RootTuple { .. })
    }

    pub fn marker(self) -> u64 {
        self.types().marker(self.has_root())
    }

    /// Product and tuple members have already passed structural verification.
    /// A cell, reference or nested aggregate needs its own placement proof.
    fn fields(fields: &[Component], kind: Kind) -> Option<Self> {
        if kind == Kind::Tuple
            && let [a, b] = fields
            && let Some((root_field, scalar)) = split_fields(a, b)
        {
            return Some(Self::RootTuple { root_field, scalar });
        }
        let scalar = |field: &Component| match field.kind {
            Kind::Scalar(ty) if ty != BuiltinType::Never => Some(ty),
            _ => None,
        };
        let words = match fields {
            [a] if kind == Kind::Product => ScalarGroup::One([scalar(a)?]),
            [a, b] => ScalarGroup::Two([scalar(a)?, scalar(b)?]),
            [a, b, c] => ScalarGroup::Three([scalar(a)?, scalar(b)?, scalar(c)?]),
            _ => return None,
        };
        Some(if kind == Kind::Product {
            Self::Product(words)
        } else {
            Self::Tuple(words)
        })
    }

    /// Compose exactly one known two-word child below a tag. Every
    /// deeper or recursive edge exceeds the three-word transport budget.
    fn nested(layout: &Value, child: impl Fn(&Ty) -> Option<WideEnum>) -> Option<Self> {
        // A scalar sibling shares the child's integer lane. Preserve the
        // declared domain even though i64 and u64 use the same storage.
        if let [a, b] = layout.cases.as_ref()
            && let ([a], [b]) = (a.fields.as_ref(), b.fields.as_ref())
        {
            let sibling = match (a.ty.kind(), b.ty.kind()) {
                (TyKind::Builtin(ty), _) => Some((1, *ty, b)),
                (_, TyKind::Builtin(ty)) => Some((0, *ty, a)),
                _ => None,
            };
            if let Some((tag, scalar, nested)) = sibling
                && let Some(inner) = child(&nested.ty)
                && scalar == inner.integer
            {
                let outer = EnumTags {
                    count: 2,
                    fields: Fields::WithInteger(tag),
                };
                return Some(Self::Nested { outer, inner });
            }
        }
        EnumTags::derive(layout, child).map(|(outer, inner)| Self::Nested { outer, inner })
    }

    pub fn types(self) -> ScalarGroup<BuiltinType> {
        match self {
            Self::Tuple(fields) | Self::Product(fields) => fields,
            Self::RootTuple { scalar, .. } => ScalarGroup::One([scalar]),
            Self::RootEnum { scalar, .. } | Self::ProductEnum { scalar, .. } => {
                ScalarGroup::Two([BuiltinType::U64, scalar])
            }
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
    pub fn derive(layout: &Value) -> Option<Self> {
        if layout.kind != Kind::Enum {
            return None;
        }
        EnumTags::derive(layout, Self::integer).map(|(tags, integer)| Self { tags, integer })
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
    fn derive<T: Copy + Eq>(layout: &Value, field: impl Fn(&Ty) -> Option<T>) -> Option<(Self, T)> {
        let mut shape = None;
        let mut populated = 0;
        let mut impossible = 0;
        let mut last = 0;
        for (index, variant) in layout.cases.iter().enumerate() {
            match variant.fields.as_ref() {
                [] => {}
                [_] if !variant.inhabited() => impossible += 1,
                [ty] => {
                    let ty = field(&ty.ty)?;
                    if shape.replace(ty).is_some_and(|prior| prior != ty) {
                        return None;
                    }
                    populated += 1;
                    last = index;
                }
                _ => return None,
            }
        }
        let shape = shape?;
        let count = layout.cases.len();
        let fields = if populated == 1 {
            let Ok(last) = u16::try_from(last) else {
                return None;
            };
            match impossible {
                0 => Fields::single_payload(count as u32, last),
                n if n + 1 == count => Fields::WithNever(last),
                _ => return None,
            }
        } else if populated == count {
            Fields::All
        } else {
            return None;
        };
        Some((
            Self {
                count: count as u32,
                fields,
            },
            shape,
        ))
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
