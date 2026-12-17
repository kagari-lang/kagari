//! Physical storage for closed enum applications carried by an immediate.
//! Zero is a vacant managed element. Reserve one nonzero code per empty
//! variant and replace the payload variant's code with its scalar interval.
//! No object address or product-local type number participates in encoding.
use crate::{
    abi::representation::valid_scalar_bits,
    declarations::{TypeDef, TypeDefKind},
    heap::ArrayKind,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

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

/// Declaration-local evidence for every closed application. Only the
/// sole payload's type can depend on the supplied arguments.
pub struct PackedEnumTemplate<'a> {
    definition: &'a TypeDef,
    payload: Option<u16>,
}

impl<'a> PackedEnumTemplate<'a> {
    /// Visit all declared payloads for storage admission, even after a
    /// second payload or a wider shape rules out packing.
    pub fn inspect(
        definition: &'a TypeDef,
        cancel: &CancellationToken,
        mut visit: impl FnMut(&'a [Ty]),
    ) -> Result<Option<Self>, Cancelled> {
        cancel.check()?;
        let mut candidate = (definition.kind == TypeDefKind::Enum
            && definition.variants.len() <= usize::from(u16::MAX) + 1)
            .then_some(Self {
                definition,
                payload: None,
            });
        for (i, variant) in definition.variants.iter().enumerate() {
            cancel.check()?;
            visit(&variant.payload);
            match (&mut candidate, variant.payload.as_slice()) {
                (_, []) | (None, _) => {}
                (Some(template), [_]) if template.payload.is_none() => {
                    template.payload = Some(i as u16);
                }
                _ => candidate = None,
            }
        }
        Ok(candidate)
    }

    /// Resolve only the direct parameter of this exact verified declaration.
    /// No constructor or instantiated layout need have been emitted.
    pub fn for_application(&self, application: &NominalTy) -> Option<PackedEnum> {
        let def = self.definition;
        if def.generic_params.len() != application.arguments.len()
            || !application.associated_types.is_empty()
        {
            return None;
        }
        let variants = def.variants.len() as u32;
        let Some(tag) = self.payload else {
            return PackedEnum::new(variants, None);
        };
        let field = &def.variants[usize::from(tag)].payload[0];
        let value = match field.kind() {
            TyKind::Parameter(param) if def.generic_params.get(param.position) == Some(param) => {
                &application.arguments[param.position]
            }
            _ => field,
        };
        let domain = match value.kind() {
            TyKind::Builtin(BuiltinType::Bool) => Domain::Bool,
            TyKind::Builtin(BuiltinType::Char) => Domain::Char,
            _ => return None,
        };
        PackedEnum::new(variants, Some((tag, domain)))
    }
}

/// A tag interval with at most one expanded scalar domain. Unassigned
/// Unicode encodings within the interval remain invalid on both paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedEnum {
    variants: u32,
    payload: Option<(u16, Domain)>,
}

impl PackedEnum {
    pub fn new(variants: u32, payload: Option<(u16, Domain)>) -> Option<Self> {
        if !(1..=u32::from(u16::MAX) + 1).contains(&variants)
            || payload.is_some_and(|(tag, _)| u32::from(tag) >= variants)
        {
            return None;
        }
        Some(Self { variants, payload })
    }

    pub fn variants(self) -> u32 {
        self.variants
    }

    pub fn payload(self) -> Option<(u16, Domain)> {
        self.payload
    }

    #[inline]
    pub fn kind(self) -> ArrayKind {
        // The largest code is at most 65536 + U+10FFFF.
        let last = self.variants + self.payload.map_or(0, |(_, domain)| domain.max_bits());
        match last {
            0..=255 => ArrayKind::U8,
            256..=65535 => ArrayKind::U16,
            _ => ArrayKind::U32,
        }
    }

    /// Reject invalid bank words before any write or shift.
    #[inline(always)]
    pub fn encode(self, tag: u16, payload: Option<u64>) -> Option<u64> {
        if u32::from(tag) >= self.variants {
            return None;
        }
        let base = u64::from(tag) + 1;
        match (self.payload, payload) {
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
        if let Some((tag, domain)) = self.payload
            && ordinal >= u64::from(tag)
        {
            let value = ordinal - u64::from(tag);
            if value <= u64::from(domain.max_bits()) {
                return domain.valid(value).then_some((tag, Some(value)));
            }
            ordinal -= u64::from(domain.max_bits());
        }
        (ordinal < u64::from(self.variants)).then_some((ordinal as u16, None))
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
