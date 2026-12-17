//! Physical storage for closed enum applications. Reserve zero for
//! vacancy. Immediate enums expand a single tag into a scalar interval.
//! A full-width integer instead keeps every payload bit beside its tag.
//! No object address or product-local type number participates in encoding.
use super::{logical::States, transport::WideEnum};
use crate::{
    abi::representation::valid_scalar_bits,
    declarations::{TypeDef, TypeDefKind},
    heap::ArrayKind,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::{collections::HashMap, mem::offset_of};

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
        assert!(!matches!(kind, ArrayKind::Wide));
        Self {
            kind,
            last: 0,
            payload: PLAIN,
            extra: 0,
        }
    }

    #[inline]
    pub fn logical(self) -> ArrayKind {
        if self.payload == PLAIN {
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
        (self.payload != PLAIN && self.kind != ArrayKind::Wide).then_some(PackedEnum(self))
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

/// Declaration evidence shared by all consumers of an admitted program.
/// Payload domains can depend on direct type parameters.
/// No reachable constructor, storage provider or source metadata is needed.
#[derive(Debug, Default)]
pub struct PackedEnums(HashMap<DefinitionId, PackedEnumTemplate>);

impl PackedEnums {
    /// Inspect each declaration once. Only a single payload can contribute
    /// a dependency. Resume at its exact field when its recipe is known.
    /// Unsupported and recursive paths never acquire a packed representation.
    pub fn derive<'a>(
        types: impl Iterator<Item = (&'a DefinitionId, &'a TypeDef)>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut layouts = Self::default();
        if !cfg!(target_pointer_width = "64") {
            return Ok(layouts);
        }
        let mut waiting = HashMap::<&DefinitionId, Vec<Pending<'_>>>::new();
        let mut work = Vec::new();
        for (owner, def) in types {
            cancel.check()?;
            let Some(pending) = inspect(owner, def, cancel)? else {
                continue;
            };
            work.push(pending);
            while let Some(mut pending) = work.pop() {
                cancel.check()?;
                let payload = match pending.payload {
                    Payload::Empty => Payload::Empty,
                    Payload::All(sources) => Payload::All(sources),
                    Payload::One(key, mut field) => {
                        match field.resolve(&layouts, Some(pending.def)) {
                            Some(Step::Resolved(source)) => Payload::One(key, source),
                            Some(Step::Wait(dependency)) => {
                                pending.payload = Payload::One(key, field);
                                waiting.entry(dependency).or_default().push(pending);
                                continue;
                            }
                            None => continue,
                        }
                    }
                };
                let template = PackedEnumTemplate {
                    arity: pending.def.generic_params.len(),
                    variants: pending.def.variants.len() as u32,
                    payload,
                };
                layouts.0.insert(pending.owner.clone(), template);
                if let Some(users) = waiting.remove(pending.owner) {
                    work.extend(users);
                }
            }
        }
        Ok(layouts)
    }

    /// Reload compares the declaration templates after ID correspondence.
    pub fn templates(&self) -> impl Iterator<Item = (&DefinitionId, &PackedEnumTemplate)> {
        self.0.iter()
    }

    /// Physical storage of a verified fixed array or sealed Buffer element.
    pub fn array(&self, element: &Ty) -> ArrayStorage {
        self.element(element)
            .unwrap_or_else(|_| ArrayStorage::plain(ArrayKind::for_element(element)))
    }

    /// The tail needs an unused zero code. A wide tail has only one byte
    /// per occupied tag even when the corresponding field uses a full word.
    pub fn element(&self, ty: &Ty) -> Result<ArrayStorage, StorageLimit> {
        match self.resolve(ty)? {
            Encoding::Packed(packed) => Ok(packed.into()),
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
            Encoding::Wide { .. } => None,
        }
    }

    fn resolve(&self, ty: &Ty) -> Result<Encoding, StorageLimit> {
        let unsupported = StorageLimit::Unsupported;
        let TyKind::Enum(app) = ty.kind() else {
            return Err(unsupported);
        };
        let template = self.template(app).ok_or(unsupported)?;
        let variants = template.variants;
        let packed = |domain| {
            PackedEnum::new(variants, domain)
                .map(Encoding::Packed)
                .ok_or(StorageLimit::Rank)
        };
        let (key, mut field) = match template.payload {
            Payload::Empty => return packed(None),
            Payload::All(ref sources) => {
                let (first, rest) = sources.split_first().ok_or(unsupported)?;
                let integer = first.resolve(app).ok_or(unsupported)?;
                if !rest
                    .iter()
                    .all(|source| source.resolve(app) == Some(integer))
                {
                    return Err(unsupported);
                }
                return Ok(Encoding::Wide {
                    variants,
                    payload: ALL_PAYLOADS,
                    signed: integer == BuiltinType::I64,
                });
            }
            Payload::One(key, field) => (key, field),
        };
        if let Field::Argument { position, empty } = field {
            let mut cursor = Cursor {
                ty: &app.arguments[position],
                empty,
            };
            let Step::Resolved(resolved) = cursor.resolve(self, None).ok_or(unsupported)? else {
                return Err(unsupported);
            };
            field = resolved;
        }
        match field {
            Field::Fixed(domain) => packed(Some((key, domain))),
            Field::Wide { signed } => Ok(Encoding::Wide {
                variants,
                payload: u32::from(key),
                signed,
            }),
            Field::Argument { .. } => Err(unsupported),
            Field::Unranked => Err(StorageLimit::Rank),
        }
    }

    fn template(&self, app: &NominalTy) -> Option<&PackedEnumTemplate> {
        let template = self.0.get(&app.declaration)?;
        (app.arguments.len() == template.arity && app.associated_types.is_empty())
            .then_some(template)
    }
}

struct Pending<'a> {
    owner: &'a DefinitionId,
    def: &'a TypeDef,
    payload: Payload<Cursor<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Fixed(Domain),
    Unranked,
    Wide { signed: bool },
    Argument { position: usize, empty: Option<u32> },
}

/// A closed layout recipe. Parameter positions are local to the
/// declaring enum and remain meaningful across a definition remap.
#[derive(Debug, PartialEq, Eq)]
pub struct PackedEnumTemplate {
    arity: usize,
    variants: u32,
    payload: Payload<Field>,
}

/// A supported domain may exceed a particular codec or owner. Neither
/// failure changes the semantic validity of the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageLimit {
    Unsupported,
    Rank,
    TagWidth,
}

enum Encoding {
    Packed(PackedEnum),
    Wide {
        variants: u32,
        payload: u32,
        signed: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Payload<T> {
    Empty,
    One(u16, T),
    All(Box<[IntegerSource]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntegerSource {
    Fixed(BuiltinType),
    Argument(usize),
}

impl IntegerSource {
    fn resolve(self, app: &NominalTy) -> Option<BuiltinType> {
        match self {
            Self::Fixed(integer) => Some(integer),
            Self::Argument(position) => WideEnum::integer(&app.arguments[position]),
        }
    }
}

// Multiple unary variants may share the same integer lane. Preserve
// parameter positions until the closed application supplies every type.
fn uniform_sources(def: &TypeDef) -> Option<Box<[IntegerSource]>> {
    def.variants
        .iter()
        .map(|variant| {
            let [ty] = variant.payload.as_slice() else {
                return None;
            };
            if let TyKind::Parameter(param) = ty.kind() {
                (def.generic_params.get(param.position) == Some(param))
                    .then_some(IntegerSource::Argument(param.position))
            } else {
                WideEnum::integer(ty).map(IntegerSource::Fixed)
            }
        })
        .collect()
}

fn inspect<'a>(
    owner: &'a DefinitionId,
    def: &'a TypeDef,
    cancel: &CancellationToken,
) -> Result<Option<Pending<'a>>, Cancelled> {
    if def.kind != TypeDefKind::Enum
        || def.variants.is_empty()
        || def.variants.len() > usize::from(u16::MAX) + 1
    {
        return Ok(None);
    }
    let mut payload = Payload::Empty;
    for (index, variant) in def.variants.iter().enumerate() {
        cancel.check()?;
        match variant.payload.as_slice() {
            [] => {}
            [ty] if matches!(payload, Payload::Empty) => {
                payload = Payload::One(index as u16, Cursor { ty, empty: None })
            }
            [_] if index == 1 => {
                let Some(sources) = uniform_sources(def) else {
                    return Ok(None);
                };
                payload = Payload::All(sources);
                break;
            }
            _ => return Ok(None),
        }
    }
    Ok(Some(Pending {
        owner,
        def,
        payload,
    }))
}

// Follow only the relevant argument of each application. Every step
// consumes a strict subtype of the admitted type tree. This handles
// Option<Option<T>> without confusing it with a recursive declaration.
// Some(0) means an enclosing one-variant enum, distinct from a bare T.
#[derive(Clone, Copy)]
struct Cursor<'a> {
    ty: &'a Ty,
    empty: Option<u32>,
}

enum Step<'a> {
    Resolved(Field),
    Wait(&'a DefinitionId),
}

impl<'a> Cursor<'a> {
    fn resolve(&mut self, layouts: &PackedEnums, owner: Option<&TypeDef>) -> Option<Step<'a>> {
        let leaf = loop {
            match self.ty.kind() {
                TyKind::Builtin(BuiltinType::Bool) => break Domain::Bool,
                TyKind::Builtin(BuiltinType::Char) => break Domain::Char,
                TyKind::Builtin(ty @ (BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32)) => {
                    let States::Exact(count) = States::scalar(*ty) else {
                        unreachable!()
                    };
                    break Domain::Rank(u32::try_from(count - 1).ok()?);
                }
                TyKind::Builtin(ty @ (BuiltinType::I64 | BuiltinType::U64))
                    if self.empty.is_none() =>
                {
                    return Some(Step::Resolved(Field::Wide {
                        signed: *ty == BuiltinType::I64,
                    }));
                }
                TyKind::Builtin(BuiltinType::I64 | BuiltinType::U64) => {
                    return Some(Step::Resolved(Field::Unranked));
                }
                TyKind::Parameter(param)
                    if owner?.generic_params.get(param.position) == Some(param) =>
                {
                    return Some(Step::Resolved(Field::Argument {
                        position: param.position,
                        empty: self.empty,
                    }));
                }
                TyKind::Enum(app) => {
                    let Some(template) = layouts.template(app) else {
                        return Some(Step::Wait(&app.declaration));
                    };
                    let before = self.empty.unwrap_or(0).checked_add(template.variants - 1)?;
                    match template.payload {
                        Payload::Empty => {
                            return Some(Step::Resolved(Field::Fixed(Domain::Rank(before))));
                        }
                        Payload::All(_) | Payload::One(_, Field::Wide { .. } | Field::Unranked) => {
                            return Some(Step::Resolved(Field::Unranked));
                        }
                        Payload::One(_, Field::Fixed(domain)) => {
                            self.empty = Some(before);
                            break domain;
                        }
                        Payload::One(_, Field::Argument { position, empty }) => {
                            self.empty = Some(before.checked_add(empty.unwrap_or(0))?);
                            self.ty = &app.arguments[position];
                        }
                    }
                }
                _ => return None,
            }
        };
        let domain = if let Some(n) = self.empty {
            let last = u128::from(n) + u128::from(leaf.last_rank());
            let Ok(last) = u32::try_from(last) else {
                return Some(Step::Resolved(Field::Unranked));
            };
            Domain::Rank(last)
        } else {
            leaf
        };
        Some(Step::Resolved(Field::Fixed(domain)))
    }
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
    use super::{
        ArrayKind, Domain, PackedEnum, PackedEnums, StorageLimit, TypeDef, TypeDefKind, WideEnum,
    };
    use crate::layout::{
        EnumLayout, EnumVariantLayout,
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
        let derive =
            |def: &TypeDef| PackedEnums::derive([(&id, def)].into_iter(), &cancel).unwrap();
        let layouts = derive(&def);
        let signed = Ty::builtin(BuiltinType::I64);
        let item = apply(signed.clone());
        let storage = layouts.array(&item);
        assert_eq!(storage.logical(), ArrayKind::Ref);
        assert_eq!(storage.packed(), None);
        assert_eq!(layouts.layout(&item), None);
        assert_eq!(layouts.array(&apply(item)).physical(), ArrayKind::Ref);
        if cfg!(target_pointer_width = "32") {
            assert_eq!(storage.physical(), ArrayKind::Ref);
            return;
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
        let values = Applications::derive([&layout].into_iter(), [].into_iter(), &cancel).unwrap();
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
        let layouts = derive(&def);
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
        let layouts = derive(&def);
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
        let layouts = derive(&def);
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
        let layouts = derive(&def);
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
