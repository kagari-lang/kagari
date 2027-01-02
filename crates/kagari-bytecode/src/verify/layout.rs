//! Product-local tail layouts. Derived only from admitted types and consumed
//! by native projection and relocation. Neither offsets nor storage choices
//! cross the wire.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::{SlotBank, opaque_storage_reference},
    declarations::native::is_buffer_declaration,
    layout::{
        logical::{Applications, Case, Kind},
        storage::{MAX_INLINE_WORDS, PackedEnum, StorageLayouts},
        transport::WideEnum,
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use crate::program::{
    CompactProgram,
    contract::{Layout, Row},
};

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
    pub fn classify<'a>(variants: impl Iterator<Item = &'a [Ty]>, packed: &StorageLayouts) -> Self {
        Self::candidate(variants, packed).0
    }

    /// Select an installed carrier when no instruction operand already carries a plan.
    fn for_installation<'a>(
        variants: impl Iterator<Item = &'a [Ty]>,
        packed: &StorageLayouts,
        has_buffer: bool,
    ) -> Self {
        let (storage, buffer) = Self::candidate(variants, packed);
        Self::bind(storage, buffer, packed.target().root_bits(), has_buffer)
    }

    fn bind(storage: Self, buffer: Option<u8>, root_bits: u32, has_buffer: bool) -> Self {
        buffer
            .filter(|_| has_buffer)
            .map_or(storage, Self::Direct)
            .for_root_bits(root_bits)
    }

    // A conditional payload must remain boxed until the linker proves
    // that the installation owns the exact non-null storage carrier.
    fn candidate<'a>(
        variants: impl Iterator<Item = impl IntoIterator<Item = &'a Ty>>,
        packed: &StorageLayouts,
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

/// Scalar span carried as one logical reference in a Compact field operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineField {
    Enum(WideEnum),
    Product(usize),
}

impl InlineField {
    fn select(ty: &Ty, packed: &StorageLayouts, offset: usize) -> Option<Self> {
        match ty.kind() {
            TyKind::Enum(_) => packed.wide(ty).map(InlineField::Enum),
            TyKind::ValueStruct(_) => packed
                .product_for(ty)
                .filter(|product| product.words() <= MAX_INLINE_WORDS.saturating_sub(offset))
                .map(|product| InlineField::Product(product.words())),
            _ => None,
        }
    }

    pub fn words(self) -> usize {
        match self {
            Self::Enum(_) => 2,
            Self::Product(words) => words,
        }
    }
}

/// Physical coordinates in the traced and scalar tails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredField {
    Bank(SlotBank, usize),
    Inline { offset: usize, layout: InlineField },
}

/// Advance the physical cursors even for hidden or uninitialized fields.
/// The extra room above MAX_INLINE_WORDS accommodates all remaining ordinary
/// and wide fields, even if every subsequent product must use a managed edge.
pub fn stored_field(counts: &mut [usize; 2], ty: &Ty, packed: &StorageLayouts) -> StoredField {
    let offset = counts[1];
    if let Some(layout) = InlineField::select(ty, packed, offset) {
        counts[1] += layout.words();
        StoredField::Inline { offset, layout }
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

impl StructStorage {
    /// A local scalar snapshot can double as the entire managed tail only
    /// when every child is physically inline at its logical word position.
    fn scalar_product(&self, case: &Case) -> bool {
        self.counts == [0, case.demand.scalars]
            && self.fields.len() == case.fields.len()
            && self
                .fields
                .iter()
                .zip(&case.fields)
                .all(|(&stored, field)| {
                    let first = field.first.scalars;
                    match (stored, field.kind) {
                        (StoredField::Bank(SlotBank::Scalar, offset), Kind::Scalar(_)) => {
                            offset == first
                        }
                        (
                            StoredField::Inline {
                                offset,
                                layout: InlineField::Product(words),
                            },
                            Kind::Product,
                        ) => offset == first && words == field.demand.scalars,
                        _ => false,
                    }
                })
    }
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
    /// Whether this exact tail needs no ordinary Host storage check.
    pub fn opaque_inputs(&self) -> bool {
        self.opaque_inputs
    }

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
        packed: &StorageLayouts,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut mapped = false;
        for ty in types.clone() {
            cancel.check()?;
            if InlineField::select(ty, packed, 0).is_some() {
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
                StoredField::Inline { .. } => None,
            };
        }
        self.fields
            .get(ordinal as usize)
            .map(|&(bank, index)| (bank, index as usize))
    }
}

#[derive(Debug, Clone)]
pub struct EnumPlan {
    pub variants: Arc<[TailPlan]>,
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
        self.storage = EnumStorage::bind(self.storage, self.buffer.take(), root_bits, has_buffer);
    }
}

#[derive(Debug)]
pub struct ModuleLayout {
    pub structures: Vec<Arc<TailPlan>>,
    pub enums: Vec<EnumPlan>,
}

impl ModuleLayout {
    pub(super) fn bind_enum_storage(
        plans: &mut [Self],
        program: &CompactProgram,
        definitions: &HashMap<Ty, Row>,
        packed: &StorageLayouts,
        has_buffer: bool,
        cancel: &CancellationToken,
    ) -> Result<HashMap<Ty, EnumStorage>, Cancelled> {
        let mut storage = HashMap::new();
        for (module, plan) in program.modules.iter().zip(plans) {
            cancel.check()?;
            for (ty, plan) in module.enumerations.iter().zip(&mut plan.enums) {
                cancel.check()?;
                if let Some(&bound) = storage.get(ty) {
                    plan.buffer = None;
                    plan.storage = bound;
                } else {
                    plan.bind(packed.target().root_bits(), has_buffer);
                    storage.insert(ty.clone(), plan.storage);
                }
            }
        }
        for (ty, &row) in definitions {
            cancel.check()?;
            if let Some(layout) = program.layout_definition(row).and_then(Layout::enumeration) {
                storage.entry(ty.clone()).or_insert_with(|| {
                    EnumStorage::for_installation(
                        layout
                            .variants
                            .iter()
                            .map(|variant| variant.payload.as_slice()),
                        packed,
                        has_buffer,
                    )
                });
            }
        }
        Ok(storage)
    }

    pub(super) fn derive(
        program: &CompactProgram,
        definitions: &HashMap<Ty, Row>,
        applications: &mut Applications,
        packed: &StorageLayouts,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, Cancelled> {
        let mut struct_plans = HashMap::new();
        let mut enum_plans = HashMap::new();
        let mut modules = Vec::with_capacity(program.modules.len());
        for module in &program.modules {
            cancel.check()?;
            let mut structures = Vec::with_capacity(module.structures.len());
            for ty in &module.structures {
                cancel.check()?;
                let row = definitions[ty];
                let plan = match struct_plans.entry(row) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let layout = program
                            .layout_definition(row)
                            .and_then(Layout::structure)
                            .expect("verified structure application");
                        let plan = TailPlan::structure(
                            layout.fields.iter().map(|field| &field.ty),
                            packed,
                            cancel,
                        )?;
                        entry.insert(Arc::new(plan))
                    }
                };
                structures.push(Arc::clone(plan));
            }
            let mut enums = Vec::with_capacity(module.enumerations.len());
            for ty in &module.enumerations {
                cancel.check()?;
                let plan = match enum_plans.entry(definitions[ty]) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        entry.insert(enum_plan(ty, applications, packed, cancel)?)
                    }
                };
                enums.push(plan.clone());
            }
            modules.push(Self { structures, enums });
        }
        applications.bind_products(
            |ty, case| {
                definitions
                    .get(ty)
                    .and_then(|row| struct_plans.get(row))
                    .and_then(|tail| tail.storage.as_deref())
                    .is_some_and(|storage| storage.scalar_product(case))
            },
            cancel,
        )?;
        Ok(modules)
    }
}

fn enum_plan(
    ty: &Ty,
    applications: &Applications,
    packed: &StorageLayouts,
    cancel: &CancellationToken,
) -> Result<EnumPlan, Cancelled> {
    let value = applications.get(ty).expect("verified enum application");
    let payloads = value
        .cases
        .iter()
        .map(|case| case.fields.iter().map(|field| &field.ty));
    let mut variants = Vec::with_capacity(value.cases.len());
    for fields in payloads.clone() {
        cancel.check()?;
        variants.push(TailPlan::new(fields, cancel)?);
    }
    let (storage, buffer) = EnumStorage::candidate(payloads, packed);
    Ok(EnumPlan {
        variants: variants.into(),
        storage,
        buffer,
    })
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
                variants: Default::default(),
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
