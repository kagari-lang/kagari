//! Product-local tail layouts. Derived only from admitted types and consumed
//! by native projection and relocation. Neither offsets nor storage choices
//! cross the wire.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::{SlotBank, opaque_storage_reference},
    declarations::native::is_buffer_declaration,
    layout::{
        logical::Applications,
        storage::{PackedEnum, PackedEnums},
        transport::WideEnum,
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use std::sync::Arc;

use crate::program::CompactModule;

/// Storage for nonempty variants of one exact nominal application. Empty
/// variants always use the existing immediate on 64-bit targets. The sole
/// reference variant can reuse a non-null, non-immediate object slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumStorage {
    Boxed,
    Scalar,
    Direct(u8),
    /// The logical root payload occupies a dense ordinal in the high
    /// bits of an outer immediate. Projection rebuilds the child word.
    Nested {
        tag: u16,
        child: PackedEnum,
    },
}

impl EnumStorage {
    /// Select a carrier from verified fields and declaration evidence.
    pub fn classify<'a>(variants: impl Iterator<Item = &'a [Ty]>, packed: &PackedEnums) -> Self {
        Self::candidate(variants, packed).0
    }

    // A conditional payload must remain boxed until the linker proves
    // that the installation owns the exact non-null storage carrier.
    fn candidate<'a>(
        variants: impl Iterator<Item = impl IntoIterator<Item = &'a Ty>>,
        packed: &PackedEnums,
    ) -> (Self, Option<u8>) {
        let mut storage = None;
        let mut buffer = None;
        for (index, payload) in variants.enumerate() {
            let mut fields = payload.into_iter();
            match (fields.next(), fields.next()) {
                (None, None) => {}
                (Some(ty), None)
                    if storage.is_none()
                        && let Ok(tag) = u16::try_from(index)
                        && let Some(child) = packed.layout(ty) =>
                {
                    storage = Some(Self::Nested { tag, child });
                }
                // Exec's opaque_storage_reference relies on every direct
                // payload excluding both Host proxies and transparent tuples.
                (Some(ty), None)
                    if storage.is_none()
                        && matches!(ty.kind(), TyKind::Struct(_) | TyKind::Array(_))
                        && index < usize::from(u8::MAX) =>
                {
                    storage = Some(Self::Direct(index as u8))
                }
                (Some(ty), None)
                    if storage.is_none()
                        && index < usize::from(u8::MAX)
                        && matches!(ty.kind(), TyKind::NativeObject(item)
                        if is_buffer_declaration(&item.declaration)
                            && item.arguments.len() == 1 && item.associated_types.is_empty()) =>
                {
                    storage = Some(Self::Boxed);
                    buffer = Some(index as u8);
                }
                (Some(ty), None)
                    if matches!(storage, None | Some(Self::Scalar))
                        && matches!(
                            ty.kind(),
                            TyKind::Builtin(
                                BuiltinType::Unit
                                    | BuiltinType::Bool
                                    | BuiltinType::Char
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
                _ => return (Self::Boxed, None),
            }
        }
        (storage.unwrap_or(Self::Scalar), buffer)
    }

    /// Carrier for a single variant of this application. Empty variants
    /// use an immediate even in an otherwise boxed application. The
    /// destination must still apply its actual root width.
    pub fn variant(self, tag: u16, counts: [usize; 2]) -> Self {
        if self.direct_tag() == Some(tag) || self.nested_child(tag).is_some() {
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

    /// Child ordinal codec for the single active managed payload, if any.
    pub fn nested_child(self, variant: u16) -> Option<PackedEnum> {
        match self {
            Self::Nested { tag, child } if tag == variant => Some(child),
            _ => None,
        }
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

/// Physical coordinates of one struct field. A wide field has a tag
/// and one full-width integer in adjacent scalar words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredField {
    Bank(SlotBank, usize),
    Wide { offset: usize, layout: WideEnum },
}

/// Advance the physical cursors even for hidden or uninitialized fields.
/// Only declaration evidence can select a persistent representation.
pub fn stored_field(counts: &mut [usize; 2], ty: &Ty, packed: &PackedEnums) -> StoredField {
    if let Some(layout) = packed.wide(ty) {
        let offset = counts[1];
        counts[1] += 2;
        StoredField::Wide { offset, layout }
    } else {
        let (bank, offset) = field_position(counts, ty);
        StoredField::Bank(bank, offset)
    }
}

/// Shared by constructor sites and retained for reload comparison.
/// Present only when a logical argument needs a different carrier.
#[derive(Debug, PartialEq, Eq)]
pub struct StructStorage {
    pub counts: [usize; 2],
    pub fields: Box<[StoredField]>,
}

/// Dense bank ordinals in declaration order. Counts include both banks.
#[derive(Debug)]
pub struct TailPlan {
    pub counts: [usize; 2],
    /// A struct or variant with these fields can store every incoming
    /// edge without inspecting Host handles. This says nothing about
    /// transitive edges, parking or closure capture.
    pub(crate) opaque_inputs: bool,
    pub storage: Option<Arc<StructStorage>>,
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
            storage: None,
        })
    }

    fn structure<'a>(
        types: impl ExactSizeIterator<Item = &'a Ty> + Clone,
        packed: &PackedEnums,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut mapped = false;
        for ty in types.clone() {
            cancel.check()?;
            if packed.wide(ty).is_some() {
                mapped = true;
                break;
            }
        }
        if !mapped {
            return Self::new(types, cancel);
        }
        let mut counts = [0; 2];
        let mut fields = Vec::with_capacity(types.len());
        let mut opaque_inputs = true;
        for ty in types {
            cancel.check()?;
            let field = stored_field(&mut counts, ty, packed);
            if matches!(field, StoredField::Bank(SlotBank::Ref, _)) {
                opaque_inputs &= opaque_storage_reference(ty);
            }
            fields.push(field);
        }
        let storage = Arc::new(StructStorage {
            counts,
            fields: fields.into_boxed_slice(),
        });
        Ok(Self {
            counts,
            opaque_inputs,
            fields: Vec::new(),
            storage: Some(storage),
        })
    }

    pub fn field(&self, ordinal: u32) -> Option<(SlotBank, usize)> {
        if let Some(storage) = &self.storage {
            return match storage.fields.get(ordinal as usize)? {
                StoredField::Bank(bank, offset) => Some((*bank, *offset)),
                StoredField::Wide { .. } => None,
            };
        }
        self.fields
            .get(ordinal as usize)
            .map(|&(bank, index)| (bank, index as usize))
    }
}

#[derive(Debug)]
pub struct EnumPlan {
    pub variants: Vec<TailPlan>,
    pub storage: EnumStorage,
    buffer: Option<u8>,
}

impl EnumPlan {
    /// An offline consumer must use the Runtime adapter for reads of this
    /// application. A boxed payload and a forwarded Buffer have different tags.
    pub(crate) fn depends_on_storage(&self) -> bool {
        self.buffer.is_some()
    }

    /// Resolve once during relocation, after the Buffer provider and
    /// declaration have been matched. New applications use the same proof.
    pub(super) fn bind(&mut self, root_bits: u32, has_buffer: bool) {
        if let Some(tag) = self.buffer.take()
            && has_buffer
        {
            self.storage = EnumStorage::Direct(tag);
        }
        self.storage = self.storage.for_root_bits(root_bits);
    }
}

#[derive(Debug)]
pub struct ModuleLayout {
    pub structures: Vec<TailPlan>,
    pub enums: Vec<EnumPlan>,
}

impl ModuleLayout {
    pub(super) fn derive(
        module: &CompactModule,
        applications: &Applications,
        packed: &PackedEnums,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let mut structures = Vec::with_capacity(module.structures.len());
        for layout in &module.structures {
            cancel.check()?;
            structures.push(TailPlan::structure(
                layout.fields.iter().map(|field| &field.ty),
                packed,
                cancel,
            )?);
        }
        let mut enums = Vec::with_capacity(module.enumerations.len());
        for layout in &module.enumerations {
            cancel.check()?;
            let value = applications
                .get(&layout.application())
                .expect("verified application");
            let mut variants = Vec::with_capacity(value.cases.len());
            let payloads = value
                .cases
                .iter()
                .map(|case| case.fields.iter().map(|field| &field.ty));
            for fields in payloads.clone() {
                cancel.check()?;
                variants.push(TailPlan::new(fields, cancel)?);
            }
            let (storage, buffer) = EnumStorage::candidate(payloads, packed);
            enums.push(EnumPlan {
                variants,
                storage,
                buffer,
            });
        }
        Ok(Self { structures, enums })
    }
}

#[cfg(test)]
mod tests {
    use super::{BuiltinType, EnumPlan, EnumStorage, Ty};
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_types::ty::NominalTy;
    use std::iter;

    #[test]
    fn direct_buffer_needs_a_unique_encodable_variant_and_linked_storage() {
        let native = |package| {
            let module = ModuleIdentity::new(package, ["buffer"]).unwrap();
            let declaration = DefinitionId::root(module)
                .unwrap()
                .child(DefinitionKind::NativeType, "Buffer", 0)
                .unwrap();
            Ty::native_object(NominalTy {
                declaration,
                arguments: vec![Ty::builtin(BuiltinType::Bool)],
                associated_types: Default::default(),
            })
        };
        let buffer = [native("kagari-alloc")];
        let impostor = [native("other")];
        let resolve = |ordinal, payload: &[Ty], other: &[Ty], bits, installed| {
            let payloads = iter::repeat_n(&[][..], ordinal).chain([payload, other]);
            let (storage, buffer) = EnumStorage::candidate(payloads, &Default::default());
            assert_eq!(storage, EnumStorage::Boxed);
            let mut plan = EnumPlan {
                variants: vec![],
                storage,
                buffer,
            };
            plan.bind(bits, installed);
            plan.storage
        };
        assert_eq!(
            resolve(254, &buffer, &[], 64, true),
            EnumStorage::Direct(254)
        );
        for fallback in [
            resolve(255, &buffer, &[], 64, true),
            resolve(0, &buffer, &[], 32, true),
            resolve(0, &buffer, &[], 64, false),
            resolve(0, &impostor, &[], 64, true),
            resolve(0, &buffer, &[Ty::builtin(BuiltinType::Bool)], 64, true),
        ] {
            assert_eq!(fallback, EnumStorage::Boxed);
        }
    }
}
