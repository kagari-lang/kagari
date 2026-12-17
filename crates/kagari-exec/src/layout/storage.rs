//! Physical storage for closed enum applications carried by an immediate.
//! Zero is a vacant managed element. Reserve one nonzero code per empty
//! variant and replace the payload variant's code with its scalar interval.
//! No object address or product-local type number participates in encoding.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain {
    Bool,
    Char,
}

impl Domain {
    #[inline]
    pub fn max_bits(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::Char => char::MAX as u32,
        }
    }

    #[inline]
    fn valid(self, bits: u64) -> bool {
        let ty = match self {
            Self::Bool => BuiltinType::Bool,
            Self::Char => BuiltinType::Char,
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

// Both sentinels are beyond every u16 variant ordinal. All ordinals
// in an empty-only application compare below NO_PAYLOAD.
const NO_PAYLOAD: u32 = 1 << 16;
const PLAIN: u32 = u32::MAX;
const _: () = {
    assert!(size_of::<ArrayStorage>() == 12);
    assert!(offset_of!(ArrayStorage, kind) == 0);
    assert!(offset_of!(ArrayStorage, last) == 2);
    assert!(offset_of!(ArrayStorage, payload) == 4);
    assert!(offset_of!(ArrayStorage, extra) == 8);
};

impl ArrayStorage {
    pub const fn plain(kind: ArrayKind) -> Self {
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
        (self.payload != PLAIN).then_some(PackedEnum(self))
    }
}

impl From<PackedEnum> for ArrayStorage {
    fn from(layout: PackedEnum) -> Self {
        layout.0
    }
}

/// Declaration evidence shared by all consumers of an admitted program.
/// The sole payload's domain can depend on a direct type parameter.
/// No reachable constructor, storage provider or source metadata is needed.
#[derive(Debug, Default)]
pub struct PackedEnums(HashMap<DefinitionId, PackedEnumTemplate>);

impl PackedEnums {
    /// Inspect each public and private definition once. A missing entry
    /// keeps the ordinary element representation for every application.
    pub fn derive<'a>(
        types: impl Iterator<Item = (&'a DefinitionId, &'a TypeDef)>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut templates = HashMap::new();
        if cfg!(target_pointer_width = "64") {
            for (id, definition) in types {
                cancel.check()?;
                if let Some(template) = PackedEnumTemplate::inspect(definition, cancel)? {
                    templates.insert(id.clone(), template);
                }
            }
        }
        Ok(Self(templates))
    }

    /// Reload compares the declaration templates after ID correspondence.
    pub fn templates(&self) -> impl Iterator<Item = (&DefinitionId, PackedEnumTemplate)> {
        self.0.iter().map(|(id, &template)| (id, template))
    }

    /// Physical storage of a verified fixed array or sealed Buffer element.
    pub fn array(&self, element: &Ty) -> ArrayStorage {
        if let TyKind::Enum(app) = element.kind()
            && let Some(template) = self.0.get(&app.declaration)
            && let Some(layout) = template.resolve(app)
        {
            return ArrayStorage::from(layout);
        }
        ArrayStorage::plain(ArrayKind::for_element(element))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Fixed(Domain),
    Parameter(usize),
}

/// A closed layout recipe. Parameter positions are local to the
/// declaring enum and remain meaningful across a definition remap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedEnumTemplate {
    arity: usize,
    variants: u32,
    payload: Option<(u16, Field)>,
}

fn domain(ty: &Ty) -> Option<Domain> {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::Bool) => Some(Domain::Bool),
        TyKind::Builtin(BuiltinType::Char) => Some(Domain::Char),
        _ => None,
    }
}

impl PackedEnumTemplate {
    fn inspect(def: &TypeDef, cancel: &CancellationToken) -> Result<Option<Self>, Cancelled> {
        if def.kind != TypeDefKind::Enum
            || def.variants.is_empty()
            || def.variants.len() > usize::from(u16::MAX) + 1
        {
            return Ok(None);
        }
        let mut payload = None;
        for (index, variant) in def.variants.iter().enumerate() {
            cancel.check()?;
            let field = match variant.payload.as_slice() {
                [] => continue,
                [ty] if payload.is_none() => ty,
                _ => return Ok(None),
            };
            let source = match field.kind() {
                TyKind::Parameter(param)
                    if def.generic_params.get(param.position) == Some(param) =>
                {
                    Field::Parameter(param.position)
                }
                _ => {
                    let Some(domain) = domain(field) else {
                        return Ok(None);
                    };
                    Field::Fixed(domain)
                }
            };
            payload = Some((index as u16, source));
        }
        Ok(Some(Self {
            arity: def.generic_params.len(),
            variants: def.variants.len() as u32,
            payload,
        }))
    }

    fn resolve(self, app: &NominalTy) -> Option<PackedEnum> {
        if app.arguments.len() != self.arity || !app.associated_types.is_empty() {
            return None;
        }
        let payload = match self.payload {
            None => None,
            Some((tag, Field::Fixed(domain))) => Some((tag, domain)),
            Some((tag, Field::Parameter(index))) => Some((tag, domain(&app.arguments[index])?)),
        };
        PackedEnum::new(self.variants, payload)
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
            (u32::from(key), domain.max_bits())
        });
        // The largest code is at most 65536 + U+10FFFF.
        let kind = match variants + extra {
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
        let domain = match self.0.extra {
            0 => return None,
            1 => Domain::Bool,
            _ => Domain::Char,
        };
        Some((self.0.payload as u16, domain))
    }

    #[inline]
    pub fn kind(self) -> ArrayKind {
        self.0.kind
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
    use super::{Domain, PackedEnum};
    use crate::heap::ArrayKind;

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
    }
}
