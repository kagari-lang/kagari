//! Physical storage for closed applications. Enum layouts reserve zero for
//! vacancy. Immediate enums expand a single tag into a scalar interval.
//! A full-width integer instead keeps every payload bit beside its tag.
//! No object address or product-local type number participates in encoding.
use super::{EnumLayout, TargetLayout, logical::States, transport::WideEnum};
use crate::{abi::representation::valid_scalar_bits, heap::ArrayKind};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use rpds::{HashTrieMapSync, VectorSync};
use std::{alloc::Layout, collections::HashMap, mem::offset_of, sync::Arc};

mod product;

/// Number of surrogate code points excluded by a dense char ordinal.
pub const SURROGATE_COUNT: u32 = 0x800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain {
    Bool,
    Char,
    /// Inclusive upper bound on an unsigned scalar or dense child ordinal.
    Rank(u32),
}

impl Domain {
    #[inline]
    pub fn max_bits(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::Char => char::MAX as u32,
            Self::Rank(last) => last,
        }
    }

    #[inline]
    fn last_rank(self) -> u32 {
        match self {
            Self::Char => self.max_bits() - SURROGATE_COUNT,
            _ => self.max_bits(),
        }
    }

    #[inline]
    fn valid(self, bits: u64) -> bool {
        let ty = match self {
            Self::Bool => BuiltinType::Bool,
            Self::Char => BuiltinType::Char,
            Self::Rank(last) => return bits <= u64::from(last),
        };
        valid_scalar_bits(ty, bits)
    }
}

/// The verified element type determines the logical bank. The tail
/// width and GC scan policy follow physical storage. The ARM64 interpreter
/// reads this record directly from a linked local. No serialized form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct ArrayStorage {
    kind: ArrayKind,
    last: u16,
    payload: u32,
    extra: u32,
}

// Sentinels are beyond every u16 variant ordinal. All ordinals
// in an empty-only application compare below NO_PAYLOAD.
// Bit 31 distinguishes a dense ordinal from raw Unicode, even if
// both domains have the same maximum. The lower 16 bits hold the tag.
const NESTED: u32 = 1 << 31;
const NO_PAYLOAD: u32 = 1 << 16;
const ALL_PAYLOADS: u32 = 1 << 17;
const PLAIN: u32 = u32::MAX;
const _: () = {
    assert!(size_of::<ArrayStorage>() == 12);
    assert!(offset_of!(ArrayStorage, kind) == 0);
    assert!(offset_of!(ArrayStorage, last) == 2);
    assert!(offset_of!(ArrayStorage, payload) == 4);
    assert!(offset_of!(ArrayStorage, extra) == 8);
};

impl ArrayStorage {
    /// Scalar or ordinary managed tail without an enum recipe.
    pub const fn plain(kind: ArrayKind) -> Self {
        assert!(!matches!(kind, ArrayKind::Wide | ArrayKind::Product));
        Self {
            kind,
            last: 0,
            payload: PLAIN,
            extra: 0,
        }
    }

    #[inline]
    pub fn logical(self) -> ArrayKind {
        if self.payload == PLAIN && self.kind != ArrayKind::Product {
            self.kind
        } else {
            ArrayKind::Ref
        }
    }

    #[inline]
    pub fn physical(self) -> ArrayKind {
        self.kind
    }

    #[inline]
    pub fn packed(self) -> Option<PackedEnum> {
        (self.payload != PLAIN && !matches!(self.kind, ArrayKind::Wide | ArrayKind::Product))
            .then_some(PackedEnum(self))
    }

    /// The transport shape of a wide element, including signedness.
    /// The stored tag is the ordinal plus one, reserving zero for vacancy.
    #[inline]
    pub fn wide(self) -> Option<WideEnum> {
        (self.kind == ArrayKind::Wide).then(|| {
            WideEnum::stored(
                u32::from(self.last) + 1,
                (self.payload != ALL_PAYLOADS).then_some(self.payload as u16),
                self.extra != 0,
            )
        })
    }
}

impl From<PackedEnum> for ArrayStorage {
    fn from(layout: PackedEnum) -> Self {
        layout.0
    }
}

/// Physical decisions for exact applications. Recursion through an
/// unresolved payload stays managed. A work list resolves each unary edge once.
#[derive(Clone, Debug, Default)]
pub struct StorageLayouts {
    target: TargetLayout,
    entries: HashTrieMapSync<Ty, Result<Encoding, StorageLimit>>,
    products: VectorSync<Arc<Product>>,
}

/// The managed scalar tail has a u32 count. Reserve space in containing
/// objects for all remaining ordinary fields, including two-word enums.
pub const MAX_INLINE_WORDS: usize = {
    let limit = (isize::MAX as usize) / size_of::<u64>();
    let count = if limit < u32::MAX as usize {
        limit
    } else {
        u32::MAX as usize
    };
    count - 2 * (u16::MAX as usize + 1)
};

#[derive(Debug, PartialEq, Eq)]
pub struct Product {
    layout: Layout,
    words: usize,
    depth: usize,
    fields: Box<[Field]>,
}

#[derive(Debug, PartialEq, Eq)]
struct Field {
    offset: usize,
    part: Part,
}

#[derive(Debug)]
enum Part {
    Scalar(ArrayKind),
    Nested(Arc<Product>),
}

// Layouts share children. Compare their identity without traversing a
// possibly exponential expansion of repeated fields.
impl PartialEq for Part {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Scalar(a), Self::Scalar(b)) => a == b,
            (Self::Nested(a), Self::Nested(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for Part {}

impl StorageLayouts {
    pub fn for_target(target: TargetLayout) -> Self {
        Self {
            target,
            ..Self::default()
        }
    }

    pub fn target(&self) -> TargetLayout {
        self.target
    }

    /// Extend the checked predecessor directly so patch bodies and
    /// installed sites agree on indices before any projection runs.
    pub fn with_enums<'a>(
        mut self,
        layouts: impl Iterator<Item = &'a EnumLayout>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        if !self.target.inline_enum() {
            return Ok(self);
        }
        let mut waiting = HashMap::<&Ty, Vec<&EnumLayout>>::new();
        let mut work = Vec::new();
        for layout in layouts {
            work.push(layout);
            while let Some(layout) = work.pop() {
                cancel.check()?;
                let key = layout.application();
                if self.entries.contains_key(&key) {
                    continue;
                }
                let state = match inspect(layout, cancel)? {
                    Payload::Empty => packed(layout, None),
                    Payload::Wide(tag, signed) => Ok(Encoding::Wide {
                        variants: layout.variants.len() as u32,
                        payload: tag,
                        signed,
                    }),
                    Payload::One(tag, ty) => {
                        if let TyKind::Enum(_) = ty.kind()
                            && !self.entries.contains_key(ty)
                        {
                            waiting.entry(ty).or_default().push(layout);
                            continue;
                        }
                        self.domain(ty)
                            .and_then(|domain| packed(layout, Some((tag, domain))))
                    }
                    Payload::Unsupported => Err(StorageLimit::Unsupported),
                };
                if let Some(users) = waiting.remove(&key) {
                    work.extend(users);
                }
                self.entries.insert_mut(key, state);
            }
        }
        Ok(self)
    }

    /// Physical storage of a verified fixed array or sealed Buffer element.
    pub fn array(&self, element: &Ty) -> ArrayStorage {
        self.element(element)
            .unwrap_or_else(|_| ArrayStorage::plain(ArrayKind::for_element(element)))
    }

    /// Resolve only in the image that bound the site or a compatible successor.
    pub fn product(&self, storage: ArrayStorage) -> Option<&Product> {
        if storage.kind != ArrayKind::Product {
            return None;
        }
        let index = (u64::from(storage.extra) << 32) | u64::from(storage.payload);
        self.products.get(index as usize).map(Arc::as_ref)
    }

    /// The tail needs an unused zero code. A wide tail has only one byte
    /// per occupied tag even when the corresponding field uses a full word.
    pub fn element(&self, ty: &Ty) -> Result<ArrayStorage, StorageLimit> {
        match self.resolve(ty)? {
            Encoding::Packed(packed) => Ok(packed.into()),
            Encoding::Product(index) => Ok(ArrayStorage {
                kind: ArrayKind::Product,
                last: 0,
                payload: index as u32,
                extra: ((index as u64) >> 32) as u32,
            }),
            Encoding::Wide {
                variants,
                payload,
                signed,
            } => {
                let count = u8::try_from(variants).map_err(|_| StorageLimit::TagWidth)?;
                Ok(ArrayStorage {
                    kind: ArrayKind::Wide,
                    last: u16::from(count - 1),
                    payload,
                    extra: u32::from(signed),
                })
            }
        }
    }

    /// A struct field has an independent tag word with no vacancy code.
    pub fn wide(&self, ty: &Ty) -> Option<WideEnum> {
        let Encoding::Wide {
            variants,
            payload,
            signed,
        } = self.resolve(ty).ok()?
        else {
            return None;
        };
        Some(WideEnum::stored(
            variants,
            (payload != ALL_PAYLOADS).then_some(payload as u16),
            signed,
        ))
    }

    /// Only dense scalar applications supply a rank interval to a parent.
    pub fn layout(&self, ty: &Ty) -> Option<PackedEnum> {
        match self.resolve(ty).ok()? {
            Encoding::Packed(packed) => Some(packed),
            Encoding::Wide { .. } | Encoding::Product(_) => None,
        }
    }

    fn resolve(&self, ty: &Ty) -> Result<Encoding, StorageLimit> {
        self.entries
            .get(ty)
            .copied()
            .unwrap_or(Err(StorageLimit::Unsupported))
    }

    fn domain(&self, ty: &Ty) -> Result<Domain, StorageLimit> {
        match ty.kind() {
            TyKind::Builtin(BuiltinType::Bool) => Ok(Domain::Bool),
            TyKind::Builtin(BuiltinType::Char) => Ok(Domain::Char),
            TyKind::Builtin(kind @ (BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32)) => {
                let States::Exact(count) = States::scalar(*kind) else {
                    unreachable!()
                };
                Ok(Domain::Rank((count - 1) as u32))
            }
            TyKind::Enum(_) => {
                let Encoding::Packed(child) = self.resolve(ty)? else {
                    return Err(StorageLimit::Rank);
                };
                let extra = child.payload().map_or(0, |(_, field)| field.last_rank());
                Ok(Domain::Rank(child.variants() - 1 + extra))
            }
            _ => Err(StorageLimit::Unsupported),
        }
    }
}

fn packed(layout: &EnumLayout, payload: Option<(u16, Domain)>) -> Result<Encoding, StorageLimit> {
    PackedEnum::new(layout.variants.len() as u32, payload)
        .map(Encoding::Packed)
        .ok_or(StorageLimit::Rank)
}

/// A supported domain may exceed a particular codec or owner. Neither
/// failure changes the semantic validity of the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageLimit {
    Unsupported,
    Rank,
    TagWidth,
}

#[derive(Debug, Clone, Copy)]
enum Encoding {
    Product(usize),
    Packed(PackedEnum),
    Wide {
        variants: u32,
        payload: u32,
        signed: bool,
    },
}

enum Payload<'a> {
    Empty,
    One(u16, &'a Ty),
    Wide(u32, bool),
    Unsupported,
}

fn inspect<'a>(
    layout: &'a EnumLayout,
    cancel: &CancellationToken,
) -> Result<Payload<'a>, Cancelled> {
    if layout.variants.is_empty() || layout.variants.len() > usize::from(u16::MAX) + 1 {
        return Ok(Payload::Unsupported);
    }
    let mut single = None;
    let mut count = 0;
    for (index, variant) in layout.variants.iter().enumerate() {
        cancel.check()?;
        let field = match variant.payload.as_slice() {
            [] => continue,
            [ty] => ty,
            _ => return Ok(Payload::Unsupported),
        };
        if let Some((_, previous)) = single
            && (previous != field || WideEnum::integer(field).is_none())
        {
            return Ok(Payload::Unsupported);
        }
        single = Some((index as u16, field));
        count += 1;
    }
    let Some((tag, field)) = single else {
        return Ok(Payload::Empty);
    };
    if let Some(integer) = WideEnum::integer(field) {
        let tag = if count == 1 {
            u32::from(tag)
        } else if count == layout.variants.len() {
            ALL_PAYLOADS
        } else {
            return Ok(Payload::Unsupported);
        };
        return Ok(Payload::Wide(tag, integer == BuiltinType::I64));
    }
    Ok(Payload::One(tag, field))
}

/// A tag interval with at most one expanded scalar domain. Unassigned
/// Unicode encodings within the interval remain invalid on both paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedEnum(ArrayStorage);

impl PackedEnum {
    pub fn new(variants: u32, payload: Option<(u16, Domain)>) -> Option<Self> {
        if !(1..=u32::from(u16::MAX) + 1).contains(&variants)
            || payload.is_some_and(|(tag, _)| u32::from(tag) >= variants)
        {
            return None;
        }
        let (payload, extra) = payload.map_or((NO_PAYLOAD, 0), |(key, domain)| {
            let mode = if matches!(domain, Domain::Rank(_)) {
                NESTED
            } else {
                0
            };
            (u32::from(key) | mode, domain.max_bits())
        });
        let kind = match variants.checked_add(extra)? {
            0..=255 => ArrayKind::U8,
            256..=65535 => ArrayKind::U16,
            _ => ArrayKind::U32,
        };
        Some(Self(ArrayStorage {
            kind,
            last: (variants - 1) as u16,
            payload,
            extra,
        }))
    }

    pub fn variants(self) -> u32 {
        u32::from(self.0.last) + 1
    }

    #[inline]
    pub fn payload(self) -> Option<(u16, Domain)> {
        let domain = if self.0.payload == NO_PAYLOAD {
            return None;
        } else if self.0.payload & NESTED != 0 {
            Domain::Rank(self.0.extra)
        } else if self.0.extra == 1 {
            Domain::Bool
        } else {
            Domain::Char
        };
        Some((self.0.payload as u16, domain))
    }

    #[inline]
    pub fn kind(self) -> ArrayKind {
        self.0.kind
    }

    /// First unassigned zero-based ordinal before densification.
    /// Nested domains have already removed their own surrogate gap.
    #[inline]
    pub fn rank_gap(self) -> Option<u32> {
        match self.payload() {
            Some((key, Domain::Char)) => Some(u32::from(key) + 0xd800),
            _ => None,
        }
    }

    /// Encode a child without a second vacancy or any invalid code points.
    #[inline]
    pub fn rank(self, tag: u16, payload: Option<u64>) -> Option<u64> {
        let ordinal = self.encode(tag, payload)? - 1;
        let past = self
            .rank_gap()
            .is_some_and(|start| ordinal >= u64::from(start + SURROGATE_COUNT));
        Some(if past {
            ordinal - u64::from(SURROGATE_COUNT)
        } else {
            ordinal
        })
    }

    /// Rebuild the child's own tag and payload, rejecting excess ordinals.
    #[inline]
    pub fn unrank(self, rank: u64) -> Option<(u16, Option<u64>)> {
        let mut code = rank.checked_add(1)?;
        if self
            .rank_gap()
            .is_some_and(|start| rank >= u64::from(start))
        {
            code = code.checked_add(u64::from(SURROGATE_COUNT))?;
        }
        self.decode(code)
    }

    /// Reject invalid bank words before any write or shift.
    #[inline(always)]
    pub fn encode(self, tag: u16, payload: Option<u64>) -> Option<u64> {
        if tag > self.0.last {
            return None;
        }
        let base = u64::from(tag) + 1;
        match (self.payload(), payload) {
            (Some((key, domain)), Some(bits)) if key == tag && domain.valid(bits) => {
                Some(base + bits)
            }
            (Some((key, domain)), None) if tag > key => Some(base + u64::from(domain.max_bits())),
            (Some((key, _)), None) if tag == key => None,
            (_, None) => Some(base),
            _ => None,
        }
    }

    /// Reject vacancies, unassigned codes and non-scalar Unicode values.
    #[inline(always)]
    pub fn decode(self, bits: u64) -> Option<(u16, Option<u64>)> {
        let mut ordinal = bits.checked_sub(1)?;
        if let Some((tag, domain)) = self.payload()
            && ordinal >= u64::from(tag)
        {
            let value = ordinal - u64::from(tag);
            if value <= u64::from(domain.max_bits()) {
                return domain.valid(value).then_some((tag, Some(value)));
            }
            ordinal -= u64::from(domain.max_bits());
        }
        (ordinal < u64::from(self.variants())).then_some((ordinal as u16, None))
    }
}

#[cfg(test)]
mod tests {
    use super::{ArrayKind, Domain, PackedEnum, StorageLayouts, StorageLimit, WideEnum};
    use crate::declarations::{TypeDef, TypeDefKind};
    use crate::layout::{
        EnumLayout, EnumVariantLayout, TargetLayout,
        logical::Applications,
        transport::{GroupLayout, Managed},
    };
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    };
    use kagari_types::{
        declaration::VariantDef,
        scalar::BuiltinType,
        ty::{GenericParam, NominalTy, Ty},
    };

    #[test]
    fn vacant_and_invalid_codes_are_never_decoded_as_an_empty_variant() {
        let flag = PackedEnum::new(3, Some((1, Domain::Bool))).unwrap();
        let cases = [(0, None), (1, Some(0)), (1, Some(1)), (2, None)];
        for (code, pair) in (1..).zip(cases) {
            assert_eq!(flag.decode(code), Some(pair));
            assert_eq!(flag.encode(pair.0, pair.1), Some(code));
        }
        for bits in [0, 5, u64::MAX] {
            assert_eq!(flag.decode(bits), None);
        }
        for (tag, value) in [(0, Some(0)), (1, None), (1, Some(2)), (3, None)] {
            assert_eq!(flag.encode(tag, value), None);
        }
        let rune = PackedEnum::new(2, Some((0, Domain::Char))).unwrap();
        assert_eq!(rune.kind(), ArrayKind::U32);
        assert_eq!(rune.decode(0xd801), None);
        assert_eq!(rune.encode(0, Some(0xdfff)), None);
        assert_eq!(rune.decode(0x110000), Some((0, Some(0x10ffff))));
        assert_eq!(rune.decode(0x110001), Some((1, None)));
        for (ordinal, tag, bits) in [
            (0xd7ff, 0, Some(0xd7ff)),
            (0xd800, 0, Some(0xe000)),
            (0x10f7ff, 0, Some(0x10ffff)),
            (0x10f800, 1, None),
        ] {
            assert_eq!(rune.rank(tag, bits), Some(ordinal));
            assert_eq!(rune.unrank(ordinal), Some((tag, bits)));
        }
        assert_eq!(rune.unrank(0x10f801), None);
        assert_eq!(rune.unrank(u64::MAX), None);
    }

    #[test]
    fn occupancy_and_extra_payload_state_both_consume_codes() {
        let last = PackedEnum::new(255, None).unwrap();
        assert_eq!(last.kind(), ArrayKind::U8);
        assert_eq!(last.decode(255), Some((254, None)));
        assert_eq!(
            PackedEnum::new(255, Some((0, Domain::Bool)))
                .unwrap()
                .kind(),
            ArrayKind::U16
        );
        let wide = PackedEnum::new(65536, None).unwrap();
        assert_eq!(wide.kind(), ArrayKind::U32);
        assert_eq!(wide.decode(65536), Some((65535, None)));
        assert!(PackedEnum::new(65537, None).is_none());
        let single = PackedEnum::new(2, Some((1, Domain::Rank(0)))).unwrap();
        assert_eq!(single.decode(2), Some((1, Some(0))));
        assert_eq!(single.encode(1, None), None);
        assert!(PackedEnum::new(2, Some((0, Domain::Rank(u32::MAX - 1)))).is_none());
    }

    #[test]
    fn full_width_payloads_need_a_separate_occupied_tag() {
        let cancel = CancellationToken::default();
        let root = DefinitionId::root(ModuleIdentity::single_file("wide.kgr")).unwrap();
        let id = root.child(DefinitionKind::Enum, "Item", 0).unwrap();
        let apply = |ty| {
            Ty::enumeration(NominalTy {
                declaration: id.clone(),
                arguments: vec![ty],
                associated_types: Default::default(),
            })
        };
        let param = GenericParam {
            owner: (&id).into(),
            position: 0,
        };
        let value = VariantDef {
            name: "Value".into(),
            payload: vec![param.as_type()],
            shape: Default::default(),
        };
        let mut def = TypeDef {
            name: "Item".into(),
            kind: TypeDefKind::Enum,
            generic_params: vec![param],
            bounds: vec![],
            fields: vec![],
            variants: vec![value.clone()],
        };
        let derive = |def: &TypeDef, target| {
            let mut closed = vec![];
            for kind in [
                BuiltinType::I64,
                BuiltinType::U64,
                BuiltinType::Bool,
                BuiltinType::U8,
                BuiltinType::U32,
                BuiltinType::F32,
            ] {
                let scalar = Ty::builtin(kind);
                for arg in [apply(scalar.clone()), scalar] {
                    closed.push(EnumLayout {
                        declaration: id.clone(),
                        arguments: vec![arg.clone()],
                        variants: def
                            .variants
                            .iter()
                            .map(|variant| EnumVariantLayout {
                                declaration: id
                                    .child(DefinitionKind::Variant, &variant.name, 0)
                                    .unwrap(),
                                shape: variant.shape.clone(),
                                payload: variant
                                    .payload
                                    .iter()
                                    .map(|ty| {
                                        if ty.contains_parameter() {
                                            arg.clone()
                                        } else {
                                            ty.clone()
                                        }
                                    })
                                    .collect(),
                            })
                            .collect(),
                    });
                }
            }
            StorageLayouts::for_target(target)
                .with_enums(closed.iter(), &cancel)
                .unwrap()
        };
        let layouts = derive(&def, TargetLayout::NATIVE64);
        let signed = Ty::builtin(BuiltinType::I64);
        let item = apply(signed.clone());
        let storage = layouts.array(&item);
        assert_eq!(storage.logical(), ArrayKind::Ref);
        assert_eq!(storage.packed(), None);
        assert_eq!(layouts.layout(&item), None);
        assert_eq!(layouts.array(&apply(item)).physical(), ArrayKind::Ref);
        let boxed = derive(&def, TargetLayout::WASM32);
        for kind in [BuiltinType::I64, BuiltinType::Bool, BuiltinType::U32] {
            let ty = apply(Ty::builtin(kind));
            assert_eq!(boxed.array(&ty).physical(), ArrayKind::Ref);
            assert_eq!(boxed.layout(&ty), None);
        }
        // A single inhabited case has no empty alternative in transit.
        let layout = EnumLayout {
            declaration: id.clone(),
            arguments: vec![signed.clone()],
            variants: vec![EnumVariantLayout {
                declaration: id.child(DefinitionKind::Variant, "Value", 0).unwrap(),
                shape: Default::default(),
                payload: vec![signed],
            }],
        };
        assert_eq!(storage.physical(), ArrayKind::Wide);
        assert_eq!(storage.physical().width(), 9);
        let values = Applications::derive(
            [layout.application()].into_iter(),
            |_| None,
            |ty| (*ty == layout.application()).then_some(&layout),
            [].into_iter(),
            &cancel,
        )
        .unwrap();
        assert_eq!(
            storage.wide(),
            WideEnum::derive(values.get(&layout.application()).unwrap())
        );
        assert!(storage.wide().unwrap().valid([0, i64::MIN as u64]));
        let applied = layout.application();
        assert_eq!(
            values.transport(&applied, true, 2),
            Ok(GroupLayout::Enum(storage.wide().unwrap()))
        );
        assert_eq!(
            values.transport(&applied, false, 2),
            Err(Managed::NoBinding)
        );
        assert_eq!(values.get(&applied).unwrap().demand.words(), 2);

        // Match the fixed and generic alternatives only after substitution.
        def.variants.push(VariantDef {
            name: "Previous".into(),
            payload: vec![Ty::builtin(BuiltinType::I64)],
            shape: Default::default(),
        });
        let layouts = derive(&def, TargetLayout::NATIVE64);
        let item = apply(Ty::builtin(BuiltinType::I64));
        let all = layouts.array(&item).wide().unwrap();
        assert!(all.valid([0, 0]));
        assert!(all.valid([1, u64::MAX]));
        assert!(!all.valid([2, 0]));
        assert_eq!(layouts.array(&apply(item)).physical(), ArrayKind::Ref);
        for other in [BuiltinType::U64, BuiltinType::Bool] {
            assert_eq!(
                layouts.array(&apply(Ty::builtin(other))).physical(),
                ArrayKind::Ref
            );
        }

        // The two tags add two states. Vacancy belongs only to the owner.
        def.variants[1].payload.clear();
        let layouts = derive(&def, TargetLayout::NATIVE64);
        let nested = |scalar| apply(apply(Ty::builtin(scalar)));
        let item = layouts.element(&nested(BuiltinType::U8)).unwrap();
        assert_eq!(item.physical(), ArrayKind::U16);
        let dense = item.packed().unwrap();
        assert_eq!(dense.decode(258), Some((1, None)));
        assert_eq!(dense.decode(257), Some((0, Some(256))));
        assert_eq!(dense.decode(259), None);
        assert_eq!(dense.decode(0), None);
        assert_eq!(
            layouts.element(&nested(BuiltinType::U32)),
            Err(StorageLimit::Rank)
        );
        assert_eq!(
            layouts.element(&nested(BuiltinType::U64)),
            Err(StorageLimit::Rank)
        );
        assert_eq!(
            layouts.element(&nested(BuiltinType::F32)),
            Err(StorageLimit::Unsupported)
        );

        // The last encodable occupied tag must still carry all 64 bits.
        def.variants = (0..254)
            .map(|index| VariantDef {
                name: format!("Empty{index}"),
                payload: vec![],
                shape: Default::default(),
            })
            .collect();
        def.variants.push(value);
        let item = apply(Ty::builtin(BuiltinType::U64));
        let layouts = derive(&def, TargetLayout::NATIVE64);
        let wide = layouts.array(&item).wide().unwrap();
        assert_eq!(layouts.wide(&item), Some(wide));
        assert!(wide.valid([254, u64::MAX]));
        assert!(wide.valid([0, 0]));
        assert!(!wide.valid([0, 1]));
        assert!(!wide.valid([255, 0]));
        def.variants.push(VariantDef {
            name: "Last".into(),
            payload: vec![],
            shape: Default::default(),
        });
        let layouts = derive(&def, TargetLayout::NATIVE64);
        assert_eq!(layouts.array(&item).physical(), ArrayKind::Ref);
        assert_eq!(layouts.element(&item), Err(StorageLimit::TagWidth));
        let field = layouts.wide(&item).unwrap();
        assert!(field.valid([255, 0]));
        assert!(!field.valid([256, 0]));
        assert!(field.valid([254, u64::MAX]));
        assert_eq!(
            layouts
                .array(&apply(Ty::builtin(BuiltinType::Bool)))
                .physical(),
            ArrayKind::U16
        );
    }
}
