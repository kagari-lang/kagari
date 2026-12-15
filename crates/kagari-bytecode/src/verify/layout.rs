//! Product-local tail layouts. Derived only from admitted types and consumed
//! by native projection and relocation. Neither offsets nor storage choices
//! cross the wire.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::abi::representation::opaque_storage_reference;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::program::CompactModule;
use kagari_exec::abi::representation::SlotBank;

/// Storage for nonempty variants of one exact nominal application. Empty
/// variants always use the existing immediate on 64-bit targets. The sole
/// reference variant can reuse a non-null, non-immediate object slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumStorage {
    Boxed,
    Scalar,
    Direct(u8),
}

impl EnumStorage {
    /// Classify the payloads independently of the machine running verification.
    pub fn classify<'a>(variants: impl Iterator<Item = &'a [Ty]>) -> Self {
        let mut storage = None;
        for (index, payload) in variants.enumerate() {
            match payload {
                [] => {}
                // Exec's opaque_storage_reference relies on every direct
                // payload excluding both Host proxies and transparent tuples.
                [ty] if storage.is_none()
                    && matches!(ty.kind(), TyKind::Struct(_) | TyKind::Array(_))
                    && index < usize::from(u8::MAX) =>
                {
                    storage = Some(Self::Direct(index as u8))
                }
                [ty] if !matches!(storage, Some(Self::Direct(_)))
                    && matches!(
                        ty.kind(),
                        TyKind::Builtin(
                            BuiltinType::Unit
                                | BuiltinType::Bool
                                | BuiltinType::I8
                                | BuiltinType::I16
                                | BuiltinType::I32
                                | BuiltinType::U8
                                | BuiltinType::U16
                                | BuiltinType::U32
                        )
                    ) =>
                {
                    storage = Some(Self::Scalar)
                }
                _ => return Self::Boxed,
            }
        }
        storage.unwrap_or(Self::Scalar)
    }

    /// Carrier for a single variant of this application. Empty variants
    /// use an immediate even in an otherwise boxed application. The
    /// destination must still apply its actual root width.
    pub fn variant(self, tag: u16, counts: [usize; 2]) -> Self {
        if self.direct_tag() == Some(tag) {
            self
        } else if counts == [0, 0] || self == Self::Scalar {
            Self::Scalar
        } else {
            Self::Boxed
        }
    }

    /// Select physical storage when linking an application to a root bank.
    pub fn for_root_bits(self, bits: u32) -> Self {
        if bits == 64 { self } else { Self::Boxed }
    }

    pub fn direct_tag(self) -> Option<u16> {
        match self {
            Self::Direct(tag) => Some(u16::from(tag)),
            _ => None,
        }
    }
}

/// Advance the verified dual-bank layout by one field in declaration order.
pub fn field_position(counts: &mut [usize; 2], ty: &Ty) -> (SlotBank, usize) {
    let bank = SlotBank::for_value(ty);
    let count = &mut counts[match bank {
        SlotBank::Ref => 0,
        SlotBank::Scalar => 1,
    }];
    let offset = *count;
    *count += 1;
    (bank, offset)
}

/// Dense bank ordinals in declaration order. Counts include both banks.
#[derive(Debug)]
pub struct TailPlan {
    pub counts: [usize; 2],
    /// A struct or variant with these fields can store every incoming
    /// edge without inspecting Host handles. This says nothing about
    /// transitive edges, parking or closure capture.
    pub(crate) opaque_inputs: bool,
    fields: Vec<(SlotBank, u32)>,
}

impl TailPlan {
    pub fn new<'a>(
        types: impl ExactSizeIterator<Item = &'a Ty>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut counts = [0; 2];
        let mut opaque_inputs = true;
        let mut fields = Vec::with_capacity(types.len());
        for ty in types {
            cancel.check()?;
            let (bank, index) = field_position(&mut counts, ty);
            if bank == SlotBank::Ref {
                opaque_inputs &= opaque_storage_reference(ty);
            }
            fields.push((bank, u32::try_from(index).expect("admitted field count")));
        }
        Ok(Self {
            counts,
            fields,
            opaque_inputs,
        })
    }

    pub fn field(&self, ordinal: u32) -> Option<(SlotBank, usize)> {
        self.fields
            .get(ordinal as usize)
            .map(|&(bank, index)| (bank, index as usize))
    }
}

#[derive(Debug)]
pub struct EnumPlan {
    pub variants: Vec<TailPlan>,
    pub storage: EnumStorage,
}

#[derive(Debug)]
pub struct ModuleLayout {
    pub structures: Vec<TailPlan>,
    pub enums: Vec<EnumPlan>,
}

impl ModuleLayout {
    pub(super) fn derive(
        module: &CompactModule,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let mut structures = Vec::with_capacity(module.structures.len());
        for layout in &module.structures {
            cancel.check()?;
            structures.push(TailPlan::new(
                layout.fields.iter().map(|field| &field.ty),
                cancel,
            )?);
        }
        let mut enums = Vec::with_capacity(module.enumerations.len());
        for layout in &module.enumerations {
            cancel.check()?;
            let mut variants = Vec::with_capacity(layout.variants.len());
            for variant in &layout.variants {
                cancel.check()?;
                variants.push(TailPlan::new(variant.payload.iter(), cancel)?);
            }
            let storage =
                EnumStorage::classify(layout.variants.iter().map(|v| v.payload.as_slice()));
            enums.push(EnumPlan { variants, storage });
        }
        Ok(Self { structures, enums })
    }
}
