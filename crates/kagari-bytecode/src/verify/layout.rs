//! Product-local tail layouts. Derived only from admitted types and consumed
//! by native projection and relocation. Neither offsets nor storage choices
//! cross the wire.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::abi::representation::opaque_storage_reference;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::program::{CompactModule, SlotBank};

/// The empty variant always fits the 64-bit managed immediate. Payloads
/// require the linked application's scalar encoding proof.
pub fn inline_variant(counts: [usize; 2], inline_payloads: bool) -> bool {
    cfg!(target_pointer_width = "64") && (counts == [0, 0] || inline_payloads)
}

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
    pub fn classify<'a>(variants: impl Iterator<Item = &'a [Ty]>) -> Self {
        if !cfg!(target_pointer_width = "64") {
            return Self::Boxed;
        }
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
