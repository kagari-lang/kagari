use std::{
    cmp::Ordering,
    collections::{HashMap, hash_map::Entry},
    slice,
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::{
    program::CompactModule,
    verify::layout::{EnumPlan, EnumStorage, ModuleLayout, StoredField, StructStorage, TailPlan},
    word::{AggregateMember, CompactOp, Opcode, Operands, read::PreparedInstruction},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::named::correspondence::normalization::{
        DefinitionNormalization, NormalizeDefinitions,
    },
    layout::{EnumVariantLayout, StructFieldLayout, storage::PackedEnum, transport::WideEnum},
};
use kagari_types::{
    language::binding,
    range::RangeKind,
    ty::{NominalTy, Ty, TyKind},
};

use crate::native::binding::NativeLinkFault;

use super::{LinkError, poll, reload::ReloadPlan};

#[derive(Debug, Clone)]
pub(crate) enum AggregateSite {
    Mapped(Arc<StructStorage>),
    WideField {
        offset: usize,
        layout: WideEnum,
    },
    RangeBound {
        kind: RangeKind,
        inline: bool,
    },
    Construct {
        tag: u16,
        counts: [usize; 2],
    },
    InlineEnum {
        tag: u16,
        payload: bool,
    },
    NestedEnum {
        tag: u16,
        child: PackedEnum,
    },
    DirectRef,
    BoxEdge {
        tag: u16,
    },
    Field {
        tag: FieldTag,
        bank: SlotBank,
        offset: usize,
    },
    EnumTag {
        variants: usize,
    },
    TestVariant {
        variants: usize,
        expected: u16,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum FieldTag {
    Struct,
    Enum(u16),
    Tuple,
}

// On GetEnumPayloadRef the extension carries either the original expected
// tag and field offset, or an index into the owning body's storage sites.
pub(crate) const DIRECT_PAYLOAD: u8 = 1;
pub(crate) const NESTED_PAYLOAD: u8 = 2;

/// Linked field operands are independent of the module's layout numbering.
#[inline]
pub(crate) fn field_operand(instruction: &PreparedInstruction) -> (u16, usize) {
    let bits = instruction.extension().bits();
    ((bits >> 16) as u16, bits as u16 as usize)
}

impl AggregateSite {
    pub(super) fn prepare(self, sites: &mut Vec<Self>) -> CompactOp {
        if let Self::Field { tag, offset, .. } = self {
            // Even two words per declared struct field fit the u16 lane.
            // The opcode already distinguishes the bank and nominal/tuple kind.
            let offset = u16::try_from(offset).expect("verified field position");
            let expected = match tag {
                FieldTag::Enum(variant) => variant,
                FieldTag::Struct | FieldTag::Tuple => 0,
            };
            return CompactOp(u32::from(offset) | (u32::from(expected) << 16));
        }
        if let Self::TestVariant { variants, expected } = self {
            // A verified member proves a nonempty layout. All live ordinals
            // fit u16, so larger sets accept the entire representable range.
            let last = u16::try_from(variants - 1).unwrap_or(u16::MAX);
            return CompactOp(u32::from(last) << 16 | u32::from(expected));
        }
        if let Self::EnumTag { variants } = self {
            return CompactOp(u32::try_from(variants).expect("verified variant count"));
        }
        let index = u32::try_from(sites.len()).expect("aggregate sites bounded by word count");
        sites.push(self);
        CompactOp(index)
    }

    /// Recover the tag check from a linked EnumTag or TestEnumVariant.
    #[inline]
    pub(crate) fn tag(instruction: &PreparedInstruction) -> Self {
        let bits = instruction.extension().bits();
        match instruction.opcode() {
            Opcode::EnumTag => Self::EnumTag {
                variants: bits as usize,
            },
            Opcode::TestEnumVariant => Self::TestVariant {
                variants: (bits >> 16) as usize + 1,
                expected: bits as u16,
            },
            _ => unreachable!("verified tag operation"),
        }
    }

    /// Recover the full checked operation for fault reporting and native effects.
    pub(crate) fn field(instruction: &PreparedInstruction) -> Self {
        let (expected, offset) = field_operand(instruction);
        let (tag, bank) = match instruction.opcode() {
            Opcode::GetStructFieldScalar | Opcode::SetStructFieldScalar => {
                (FieldTag::Struct, SlotBank::Scalar)
            }
            Opcode::GetStructFieldRef | Opcode::SetStructFieldRef => {
                (FieldTag::Struct, SlotBank::Ref)
            }
            Opcode::GetTupleFieldScalar => (FieldTag::Tuple, SlotBank::Scalar),
            Opcode::GetTupleFieldRef => (FieldTag::Tuple, SlotBank::Ref),
            Opcode::GetEnumPayloadScalar => (FieldTag::Enum(expected), SlotBank::Scalar),
            Opcode::GetEnumPayloadRef => (FieldTag::Enum(expected), SlotBank::Ref),
            _ => unreachable!("verified field operation"),
        };
        AggregateSite::Field { tag, bank, offset }
    }
}

/// The exact tags and inline tail bank of a checked Core Option application.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NativeOptionLayout {
    pub(crate) some: u16,
    pub(crate) none: u16,
    pub(crate) payload_bank: SlotBank,
    pub(crate) storage: EnumStorage,
}

/// The checked fieldless variants, optionally inside the checked Some variant.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NativeOrderingLayout {
    tags: [u16; 3],
    pub(crate) wrapper: Option<u16>,
}

impl NativeOrderingLayout {
    /// Every Ordering variant is empty, so its dense ordinal is its tag.
    pub(crate) fn immediate(self, order: Ordering) -> (u16, Option<u64>) {
        let tag = self.tag(order);
        match self.wrapper {
            Some(outer) => (outer, Some(u64::from(tag))),
            None => (tag, None),
        }
    }

    pub(crate) fn tag(self, order: Ordering) -> u16 {
        let [less, equal, greater] = self.tags;
        match order {
            Ordering::Less => less,
            Ordering::Equal => equal,
            Ordering::Greater => greater,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct LayoutKey {
    declaration: DefinitionId,
    arguments: Vec<Ty>,
}

#[derive(Debug, PartialEq, Eq)]
enum LayoutContract {
    Struct(Vec<StructFieldLayout>, Option<Arc<StructStorage>>),
    Enum(EnumContract),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EnumContract {
    pub(crate) variants: Vec<EnumVariantLayout>,
    pub(crate) storage: EnumStorage,
}

/// Retained contracts keyed by nominal application, independent of module-local
/// wire numbering or the module in which an application was used.
#[derive(Debug, Default)]
pub(crate) struct AggregateContracts(HashMap<LayoutKey, LayoutContract>);

impl DefinitionReferences for AggregateContracts {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for (key, layout) in &self.0 {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            visit(&key.declaration)?;
            key.arguments.visit_definition_ids(visit, cancel)?;
            match layout {
                LayoutContract::Struct(fields, _) => fields.visit_definition_ids(visit, cancel)?,
                LayoutContract::Enum(layout) => {
                    layout.variants.visit_definition_ids(visit, cancel)?
                }
            }
        }
        Ok(())
    }
}

impl NormalizeDefinitions for LayoutKey {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            declaration: mapper.reference(&self.declaration)?,
            arguments: self.arguments.normalize_definitions(mapper)?,
        })
    }
}

impl NormalizeDefinitions for LayoutContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(match self {
            Self::Struct(fields, storage) => {
                Self::Struct(fields.normalize_definitions(mapper)?, storage.clone())
            }
            Self::Enum(layout) => Self::Enum(EnumContract {
                variants: layout.variants.normalize_definitions(mapper)?,
                storage: layout.storage,
            }),
        })
    }
}

impl AggregateContracts {
    pub(super) fn module(
        &mut self,
        module: &CompactModule,
        plans: ModuleLayout,
        cancel: &CancellationToken,
    ) -> Result<ModuleAggregates, LinkError> {
        let ModuleLayout { structures, enums } = plans;
        for (layout, plan) in module.structures.iter().zip(&structures) {
            poll(cancel)?;
            self.insert(&layout.declaration, &layout.arguments, || {
                LayoutContract::Struct(layout.fields.clone(), plan.storage.clone())
            });
        }
        for (layout, plan) in module.enumerations.iter().zip(&enums) {
            poll(cancel)?;
            self.insert(&layout.declaration, &layout.arguments, || {
                LayoutContract::Enum(EnumContract {
                    variants: layout.variants.clone(),
                    storage: plan.storage,
                })
            });
        }
        Ok(ModuleAggregates { structures, enums })
    }

    fn insert(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        contract: impl FnOnce() -> LayoutContract,
    ) -> &LayoutContract {
        let key = LayoutKey {
            declaration: declaration.clone(),
            arguments: arguments.to_vec(),
        };
        // Independent compact verification already reconciles repeated layouts.
        self.0.entry(key).or_insert_with(contract)
    }

    pub(crate) fn struct_fields(&self, application: &NominalTy) -> Option<&[StructFieldLayout]> {
        if !application.associated_types.is_empty() {
            return None;
        }
        match self.0.get(&LayoutKey {
            declaration: application.declaration.clone(),
            arguments: application.arguments.clone(),
        })? {
            LayoutContract::Struct(fields, _) => Some(fields),
            LayoutContract::Enum(_) => None,
        }
    }

    pub(crate) fn native_option<'a>(
        &self,
        ty: &'a Ty,
    ) -> Result<(NativeOptionLayout, &'a Ty), NativeLinkFault> {
        let option = binding::option_declaration();
        let TyKind::Enum(nominal) = ty.kind() else {
            return Err(NativeLinkFault::Mismatch);
        };
        let [payload] = nominal.arguments.as_slice() else {
            return Err(NativeLinkFault::Mismatch);
        };
        if nominal.declaration != option || !nominal.associated_types.is_empty() {
            return Err(NativeLinkFault::Mismatch);
        }
        let contract = self.enumeration(ty)?;
        let variants = contract.variants.as_slice();
        let [first, second] = variants else {
            return Err(NativeLinkFault::Mismatch);
        };
        let some_id = option.child(DefinitionKind::Variant, "Some", 0).unwrap();
        let none_id = option.child(DefinitionKind::Variant, "None", 0).unwrap();
        let ((some, some_tag), (none, none_tag)) = if first.declaration == some_id {
            ((first, 0), (second, 1))
        } else {
            ((second, 1), (first, 0))
        };
        if some.declaration != some_id
            || none.declaration != none_id
            || some.payload.as_slice() != slice::from_ref(payload)
            || !none.payload.is_empty()
            || some.shape.labels().is_some()
            || none.shape.labels().is_some()
        {
            return Err(NativeLinkFault::Mismatch);
        }
        Ok((
            NativeOptionLayout {
                some: some_tag,
                none: none_tag,
                payload_bank: SlotBank::for_value(payload),
                storage: contract.storage,
            },
            payload,
        ))
    }

    /// Resolve the exact Core comparison variants once per linked adapter.
    /// The provider still chooses the live value on each call.
    pub(super) fn native_ordering(
        &self,
        result: &Ty,
    ) -> Result<NativeOrderingLayout, NativeLinkFault> {
        let (ordering, wrapper) = match result.kind() {
            TyKind::Enum(ty) if ty.declaration == binding::option_declaration() => {
                let (layout, payload) = self.native_option(result)?;
                let valid_storage = if usize::BITS == 64 {
                    layout.storage.nested_child(layout.some).is_some()
                } else {
                    layout.storage == EnumStorage::Boxed
                };
                if layout.payload_bank != SlotBank::Ref || !valid_storage {
                    return Err(NativeLinkFault::Mismatch);
                }
                (payload, Some(layout.some))
            }
            _ => (result, None),
        };
        let owner = binding::ordering_declaration();
        if !matches!(ordering.kind(), TyKind::Enum(ty) if ty.declaration == owner && ty.arguments.is_empty())
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let variants = self.variants(ordering)?;
        if variants.len() != 3 {
            return Err(NativeLinkFault::Mismatch);
        }
        let resolve = |name| {
            let id = owner.child(DefinitionKind::Variant, name, 0).unwrap();
            variants
                .iter()
                .position(|v| {
                    v.declaration == id && v.payload.is_empty() && v.shape.labels().is_none()
                })
                .map(|index| index as u16)
                .ok_or(NativeLinkFault::Mismatch)
        };
        Ok(NativeOrderingLayout {
            tags: [resolve("Less")?, resolve("Equal")?, resolve("Greater")?],
            wrapper,
        })
    }

    /// A scalar success and either Never or an enum with fieldless errors.
    /// These adapters emit authored error ordinals, checked here before linking.
    pub(super) fn check_scalar_result(
        &self,
        ty: &Ty,
        names: &[&str],
    ) -> Result<(), NativeLinkFault> {
        let TyKind::Enum(result) = ty.kind() else {
            return Err(NativeLinkFault::Mismatch);
        };
        let [value, error] = result.arguments.as_slice() else {
            return Err(NativeLinkFault::Mismatch);
        };
        if result.declaration != binding::result_declaration()
            || !result.associated_types.is_empty()
            || SlotBank::for_value(value) != SlotBank::Scalar
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let [ok, err] = self.variants(ty)? else {
            return Err(NativeLinkFault::Mismatch);
        };
        let member = |variant: &EnumVariantLayout, name: &str, payload: &[Ty]| {
            variant.declaration.name() == Some(name)
                && variant.payload == payload
                && variant.shape.labels().is_none()
        };
        if !member(ok, "Ok", slice::from_ref(value)) || !member(err, "Err", slice::from_ref(error))
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let errors = if error.is_never() {
            &[]
        } else {
            self.variants(error)?
        };
        if errors.len() != names.len()
            || !errors
                .iter()
                .zip(names)
                .all(|(variant, name)| member(variant, name, &[]))
        {
            return Err(NativeLinkFault::Mismatch);
        }
        Ok(())
    }

    pub(crate) fn variants(&self, ty: &Ty) -> Result<&[EnumVariantLayout], NativeLinkFault> {
        Ok(&self.enumeration(ty)?.variants)
    }

    pub(crate) fn enumeration(&self, ty: &Ty) -> Result<&EnumContract, NativeLinkFault> {
        let TyKind::Enum(nominal) = ty.kind() else {
            return Err(NativeLinkFault::Mismatch);
        };
        if !nominal.associated_types.is_empty() {
            return Err(NativeLinkFault::Mismatch);
        }
        match self.0.get(&LayoutKey {
            declaration: nominal.declaration.clone(),
            arguments: nominal.arguments.clone(),
        }) {
            Some(LayoutContract::Enum(variants)) => Ok(variants),
            Some(_) => Err(NativeLinkFault::Mismatch),
            None => Err(NativeLinkFault::Missing),
        }
    }

    pub(super) fn check_reload(
        &self,
        previous: &Self,
        plan: &ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut next = HashMap::with_capacity(self.0.len());
        for (key, layout) in &self.0 {
            poll(cancel)?;
            let normalized = plan.candidate.normalize(key, cancel)?;
            if next.insert(normalized, layout).is_some() {
                return Err(LinkError::IncompatibleAggregateLayout(
                    key.declaration.clone(),
                ));
            }
        }
        for (key, old) in &previous.0 {
            poll(cancel)?;
            // An escaped object may survive any number of publications. Don't
            // allow a missing layout to drop the baseline for a later reload.
            let normalized = plan.previous.normalize(key, cancel)?;
            let preserved = match next.get(&normalized) {
                Some(candidate) => plan.equivalent(old, *candidate, cancel)?,
                None => false,
            };
            if !preserved {
                return Err(LinkError::IncompatibleAggregateLayout(
                    key.declaration.clone(),
                ));
            }
        }
        Ok(())
    }
}

/// Temporary plans indexed like the verified module, shared by all its sites.
pub(super) struct ModuleAggregates {
    structures: Vec<TailPlan>,
    enums: Vec<EnumPlan>,
}

impl ModuleAggregates {
    /// After relocation C is free. On payload reads it selects a projection;
    /// tag tests still need the direct variant ordinal itself. Zero selects
    /// the ordinary path even for an originally nonzero field position.
    pub(super) fn relocate_read(&self, words: &mut [CompactOp], operands: Operands) {
        if let Operands::AggregateRead { layout, member, .. } = operands
            && !matches!(member, AggregateMember::Field(_))
        {
            // All aggregate reads end in primary + extension, even with Wide.
            let index = words.len() - 2;
            let primary = &mut words[index];
            let [op, a, b, _] = primary.to_le_bytes();
            let storage = self.enums[layout as usize]
                .storage
                .for_root_bits(usize::BITS);
            let marker = match (member, storage) {
                (AggregateMember::Payload { .. }, EnumStorage::Direct(_)) => DIRECT_PAYLOAD,
                (AggregateMember::Payload { .. }, EnumStorage::Nested { .. }) => NESTED_PAYLOAD,
                (_, EnumStorage::Direct(ordinal)) => ordinal + 1,
                _ => 0,
            };
            *primary = CompactOp::from_le_bytes([op, a, b, marker]);
        }
    }

    pub(super) fn range_bound(&self, kind: RangeKind, layout: u32) -> AggregateSite {
        AggregateSite::RangeBound {
            kind,
            inline: self.enums[layout as usize].storage == EnumStorage::Scalar,
        }
    }

    pub(super) fn site(&self, operands: Operands, physical: bool) -> Option<AggregateSite> {
        let site = match operands {
            Operands::Construct {
                layout, variant, ..
            } => {
                let index = layout as usize;
                match variant {
                    None if !physical && let Some(storage) = &self.structures[index].storage => {
                        AggregateSite::Mapped(Arc::clone(storage))
                    }
                    None => AggregateSite::Construct {
                        tag: 0,
                        counts: self.structures[index].counts,
                    },
                    Some(variant) => {
                        let plan = &self.enums[index];
                        let tag = variant as u16;
                        let counts = plan.variants[variant as usize].counts;
                        match plan.storage.variant(tag, counts).for_root_bits(usize::BITS) {
                            EnumStorage::Direct(_) => AggregateSite::DirectRef,
                            EnumStorage::Nested { tag, child } => {
                                AggregateSite::NestedEnum { tag, child }
                            }
                            EnumStorage::Scalar => AggregateSite::InlineEnum {
                                tag,
                                payload: counts[1] != 0,
                            },
                            EnumStorage::Boxed if counts == [1, 0] => {
                                AggregateSite::BoxEdge { tag }
                            }
                            EnumStorage::Boxed => AggregateSite::Construct { tag, counts },
                        }
                    }
                }
            }
            Operands::StructFieldWrite { layout, field, .. } => {
                field_site(&self.structures[layout as usize], field, FieldTag::Struct)
            }
            Operands::AggregateRead { layout, member, .. } => {
                let index = layout as usize;
                match member {
                    AggregateMember::Field(field) => {
                        field_site(&self.structures[index], field, FieldTag::Struct)
                    }
                    AggregateMember::Payload { variant, field } => {
                        let plan = &self.enums[index];
                        if let EnumStorage::Nested { tag, child } =
                            plan.storage.for_root_bits(usize::BITS)
                        {
                            debug_assert_eq!((variant, field), (u32::from(tag), 0));
                            AggregateSite::NestedEnum { tag, child }
                        } else {
                            field_site(
                                &plan.variants[variant as usize],
                                field,
                                FieldTag::Enum(variant as u16),
                            )
                        }
                    }
                    AggregateMember::Tag => AggregateSite::EnumTag {
                        variants: self.enums[index].variants.len(),
                    },
                    AggregateMember::Variant(expected) => AggregateSite::TestVariant {
                        variants: self.enums[index].variants.len(),
                        expected: expected as u16,
                    },
                }
            }
            _ => return None,
        };
        Some(site)
    }
}

/// Structural layouts come from verified local types; no module layout record
/// or retained nominal contract is needed. Share offset preparation per slot.
#[derive(Default)]
pub(super) struct TupleSites(HashMap<u32, TailPlan>);

impl TupleSites {
    pub(super) fn site(
        &mut self,
        refs: &[SlotType],
        operands: Operands,
        cancel: &CancellationToken,
    ) -> Result<Option<AggregateSite>, LinkError> {
        let receiver = match operands {
            Operands::MakeTuple { dst, .. } => dst,
            Operands::TupleField { receiver, .. } => receiver,
            _ => return Ok(None),
        };
        let tail = match self.0.entry(receiver) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let TyKind::Tuple(fields) = refs[receiver as usize].semantic_type().kind() else {
                    unreachable!("verified tuple value");
                };
                entry
                    .insert(TailPlan::new(fields.iter(), cancel).map_err(|_| LinkError::Cancelled)?)
            }
        };
        Ok(Some(match operands {
            Operands::MakeTuple { .. } => AggregateSite::Construct {
                tag: 0,
                counts: tail.counts,
            },
            Operands::TupleField { field, .. } => field_site(tail, field, FieldTag::Tuple),
            _ => unreachable!("tuple site"),
        }))
    }
}

fn field_site(tail: &TailPlan, field: u32, tag: FieldTag) -> AggregateSite {
    if let Some(storage) = &tail.storage
        && let StoredField::Wide { offset, layout } = storage.fields[field as usize]
    {
        return AggregateSite::WideField { offset, layout };
    }
    let (bank, offset) = tail.field(field).expect("verified field");
    AggregateSite::Field { tag, bank, offset }
}
