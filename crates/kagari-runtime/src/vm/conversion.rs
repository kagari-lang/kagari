//! Owned conversion of immediate Compact aggregate children.

use std::{fmt, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::layout::{EnumStorage, StoredField, field_position, stored_field};
use kagari_exec::{abi::representation::SlotBank, layout::storage::StorageLayouts};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    code::{Descriptors, aggregate::FieldTag},
    heap::GcSlot,
    native::binding::NativeLinkFault,
    scalar::Scalar,
};

#[cfg(test)]
use super::Vm;

use super::{
    Execution, Fault, Returned, TypedRoot,
    aggregate::{check_field_tag, check_variant, read_tail_element},
    check_execution_cancel, valid_scalar,
};

mod adapter;
mod array;
mod collections;
pub(crate) mod derive;
pub(crate) mod element;
pub(crate) mod named;
pub(crate) mod schema;
#[cfg(feature = "serde")]
pub(crate) mod serde;
#[cfg(test)]
mod tests;
pub(crate) mod types;

#[derive(Debug, Clone)]
pub(crate) enum ConversionMember {
    Field(String),
    Element(usize),
}

impl fmt::Display for ConversionMember {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => write!(formatter, "field {name}"),
            Self::Element(index) => write!(formatter, "element {index}"),
        }
    }
}

pub(super) fn at_member(cause: Fault, member: ConversionMember) -> Fault {
    match cause {
        Fault::Cancelled => cause,
        cause => Fault::ConversionMember {
            member,
            cause: Box::new(cause),
        },
    }
}

/// A conversion carrier keeps the exact scalar type or an independent actor root.
pub(crate) enum ConversionValue {
    Scalar { ty: BuiltinType, bits: u64 },
    Ref(TypedRoot, Option<Arc<ConversionAncestor>>),
}

pub(crate) struct ConversionAncestor {
    root: TypedRoot,
    parent: Option<Arc<Self>>,
}

impl ConversionValue {
    pub(crate) fn from_root(root: TypedRoot) -> Self {
        Self::Ref(root, None)
    }

    fn root(&self) -> Result<&TypedRoot, Fault> {
        match self {
            Self::Ref(root, _) => Ok(root),
            Self::Scalar { .. } => Err(Fault::InvalidAggregateLayout),
        }
    }

    pub(crate) fn from_scalar<T: Scalar>(value: T) -> Self {
        Self::Scalar {
            ty: T::TYPE,
            bits: value.encode(),
        }
    }

    pub(crate) fn scalar<T: Scalar>(&self) -> Option<T> {
        match self {
            Self::Scalar { ty, bits } if *ty == T::TYPE => T::decode(*bits),
            _ => None,
        }
    }

    fn check(&self, expected: &Ty) -> Result<(), Fault> {
        let matching = match self {
            Self::Scalar { ty, bits } => {
                matches!(expected.kind(), TyKind::Builtin(expected) if expected == ty)
                    && valid_scalar(expected, *bits)
            }
            Self::Ref(root, _) => root.ty() == expected,
        };
        if matching {
            Ok(())
        } else {
            Err(Fault::InvalidAggregateLayout)
        }
    }
}

/// One linked aggregate application and its authored-order fields. The linker
/// supplies the already verified types and, for an enum, the selected variant.
pub(crate) struct ConversionLayout {
    ty: Ty,
    tag: FieldTag,
    fields: Box<[RecordField]>,
    counts: [usize; 2],
}

struct RecordField {
    ty: Ty,
    storage: StoredField,
}

/// Named records may have an admitted closed schema without a linked application.
/// Derive the same representation there so a later image cannot misread an
/// existing root if it introduces a first projection of this declaration.
fn enum_storage(descriptors: &Descriptors, ty: &Ty) -> Result<EnumStorage, Fault> {
    match descriptors.aggregates.enumeration(ty) {
        Ok(layout) => Ok(layout.storage),
        Err(NativeLinkFault::Missing) => {
            let TyKind::Enum(nominal) = ty.kind() else {
                return Err(Fault::InvalidAggregateLayout);
            };
            if !nominal.arguments.is_empty() || !nominal.associated_types.is_empty() {
                return Err(Fault::InvalidAggregateLayout);
            }
            let schema = descriptors
                .record_schemas
                .for_declaration(&nominal.declaration)
                .ok_or(Fault::InvalidAggregateLayout)?;
            Ok(EnumStorage::classify(
                schema.variants.iter().map(|v| v.payload.as_slice()),
                &descriptors.storage_layouts,
            )
            .for_root_bits(usize::BITS))
        }
        Err(_) => Err(Fault::InvalidAggregateLayout),
    }
}

impl ConversionLayout {
    fn storage(&self, descriptors: &Descriptors) -> Result<EnumStorage, Fault> {
        if matches!(self.tag, FieldTag::Enum(_)) {
            return enum_storage(descriptors, &self.ty);
        }
        Ok(EnumStorage::Boxed)
    }

    pub(crate) fn new(
        ty: Ty,
        tag: FieldTag,
        fields: impl ExactSizeIterator<Item = Ty>,
        packed: &StorageLayouts,
        cancel: &CancellationToken,
    ) -> Result<Self, Fault> {
        let mut counts = [0; 2];
        let mut layout = Vec::new();
        layout
            .try_reserve_exact(fields.len())
            .map_err(|_| Fault::AllocationFailure)?;
        for ty in fields {
            check_execution_cancel(cancel)?;
            // A record-only declaration uses the same physical positions even
            // before a linked body first projects one of its fields.
            let storage = if matches!(tag, FieldTag::Struct) {
                stored_field(&mut counts, &ty, packed)
            } else {
                let (bank, offset) = field_position(&mut counts, &ty);
                StoredField::Bank(bank, offset)
            };
            layout.push(RecordField { ty, storage });
        }
        Ok(Self {
            ty,
            tag,
            fields: layout.into_boxed_slice(),
            counts,
        })
    }
}

#[cfg(test)]
impl Vm {
    pub(crate) fn conversion_snapshot(
        &mut self,
        layout: &ConversionLayout,
        receiver: &TypedRoot,
        cancel: &CancellationToken,
    ) -> Result<Vec<ConversionValue>, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            execution.conversion_snapshot(
                layout,
                receiver,
                layout.storage(execution.native_descriptors())?,
            )
        })
    }

    pub(crate) fn conversion_construct(
        &mut self,
        layout: &ConversionLayout,
        values: &[ConversionValue],
        cancel: &CancellationToken,
    ) -> Result<TypedRoot, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            execution.conversion_construct(layout, values)
        })
    }
}

impl Execution<'_> {
    /// Snapshot every immediate child before invoking a visitor. Every returned
    /// reference owns a root, so an alias may change or collect the receiver
    /// between visits without changing the captured children.
    pub(crate) fn conversion_snapshot(
        &mut self,
        layout: &ConversionLayout,
        receiver: &TypedRoot,
        storage: EnumStorage,
    ) -> Result<Vec<ConversionValue>, Fault> {
        self.check_cancel()?;
        if receiver.ty() != &layout.ty {
            return Err(Fault::InvalidAggregateLayout);
        }
        let mut slot = self.heap.root_slot(receiver.root())?;
        self.check_parkable(&[slot], false)?;
        // SAFETY: the receiver owns an actor root. These lengths are read
        // without keeping any borrow across a root operation or a visitor.
        let actual = unsafe {
            if let FieldTag::Enum(expected) = layout.tag {
                check_variant(self.heap, slot, expected, storage.direct_tag())?;
                let nested = storage.nested_child(expected);
                if nested.is_some() || storage.direct_tag() == Some(expected) {
                    let [field] = layout.fields.as_ref() else {
                        return Err(Fault::InvalidAggregateLayout);
                    };
                    let mut values = Vec::new();
                    values
                        .try_reserve_exact(1)
                        .map_err(|_| Fault::AllocationFailure)?;
                    values.push(if let Some(child) = nested {
                        let value = slot
                            .nested_payload(expected, child)
                            .ok_or(Fault::InvalidAggregateLayout)?;
                        self.conversion_child(&field.ty, Returned::Ref(value))?
                    } else {
                        ConversionValue::from_root(TypedRoot {
                            ty: field.ty.clone(),
                            root: receiver.root().clone(),
                        })
                    });
                    return Ok(values);
                }
            } else {
                check_field_tag(self.heap, slot, layout.tag)?;
            }
            [
                self.heap.refs(slot)?.len(),
                self.heap.value_scalars(slot, &mut 0)?.len(),
            ]
        };
        if actual != layout.counts {
            return Err(Fault::InvalidAggregateLayout);
        }

        let mut children = Vec::new();
        children
            .try_reserve_exact(layout.fields.len())
            .map_err(|_| Fault::AllocationFailure)?;
        for field in &layout.fields {
            self.check_cancel()?;
            match field.storage {
                StoredField::Bank(bank, offset) => {
                    // SAFETY: the rooted type and count checks above establish
                    // this coordinate and retain the child until registration.
                    let value = unsafe { read_tail_element(self.heap, slot, bank, offset) }?
                        .ok_or(Fault::InvalidAggregateLayout)?;
                    children.push(unsafe { self.conversion_child(&field.ty, value) }?);
                }
                StoredField::Inline { offset, layout } => {
                    // SAFETY: the parent stays externally rooted and all earlier
                    // children own independent roots across materialization.
                    let child = unsafe { self.box_wide_field(slot, offset, layout) }?;
                    // SAFETY: register this scalar leaf before any safepoint.
                    children
                        .push(unsafe { self.conversion_child(&field.ty, Returned::Ref(child)) }?);
                    slot = self.heap.root_slot(receiver.root())?;
                }
            }
        }
        Ok(children)
    }

    /// # Safety
    /// `value` is a field read at its verified bank and offset. A reference
    /// must be live in this heap and have the specified exact type.
    pub(super) unsafe fn conversion_child(
        &mut self,
        ty: &Ty,
        value: Returned,
    ) -> Result<ConversionValue, Fault> {
        match value {
            Returned::Ref(child) => Ok(ConversionValue::from_root(TypedRoot {
                ty: ty.clone(),
                // SAFETY: the caller keeps the child live through registration.
                root: unsafe { self.heap.root(child) }?,
            })),
            Returned::Scalar(bits) if valid_scalar(ty, bits) => {
                let TyKind::Builtin(ty) = ty.kind() else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                Ok(ConversionValue::Scalar { ty: *ty, bits })
            }
            Returned::Scalar(_) | Returned::Unit => Err(Fault::InvalidAggregateLayout),
        }
    }

    pub(crate) fn conversion_construct(
        &mut self,
        layout: &ConversionLayout,
        values: &[ConversionValue],
    ) -> Result<TypedRoot, Fault> {
        let descriptors = Arc::clone(self.native_descriptors());
        self.conversion_construct_in(&descriptors, layout, values)
    }

    /// Validate every child and reserve the complete aggregate before publishing
    /// its sole result root. The staging values protect their references through
    /// the allocation poll and are owned by the calling conversion scope.
    fn conversion_construct_in(
        &mut self,
        descriptors: &Descriptors,
        layout: &ConversionLayout,
        values: &[ConversionValue],
    ) -> Result<TypedRoot, Fault> {
        self.check_cancel()?;
        if values.len() != layout.fields.len() {
            return Err(Fault::InvalidAggregateLayout);
        }
        let mut refs = Vec::new();
        let mut scalars = Vec::new();
        refs.try_reserve_exact(layout.counts[0])
            .and_then(|()| scalars.try_reserve_exact(layout.counts[1]))
            .map_err(|_| Fault::AllocationFailure)?;
        for (field, value) in layout.fields.iter().zip(values) {
            self.check_cancel()?;
            value.check(&field.ty)?;
            match (field.storage, value) {
                (StoredField::Bank(SlotBank::Ref, _), ConversionValue::Ref(value, _)) => {
                    refs.push(self.heap.root_slot(value.root())?);
                }
                (StoredField::Bank(SlotBank::Scalar, _), ConversionValue::Scalar { bits, .. }) => {
                    scalars.push(*bits);
                }
                (StoredField::Inline { layout, .. }, ConversionValue::Ref(value, _)) => {
                    let slot = self.heap.root_slot(value.root())?;
                    self.check_parkable(&[slot], false)?;
                    self.reject_host_storage(&[slot])?;
                    // SAFETY: the exact source root belongs to the conversion scope.
                    unsafe { self.append_inline(layout, slot, &mut scalars) }?;
                }
                _ => return Err(Fault::InvalidAggregateLayout),
            }
        }
        let storage = layout.storage(descriptors)?;
        let slot =
            self.allocate_aggregate(layout.tag, storage, descriptors.epoch(), &refs, &scalars)?;
        Ok(TypedRoot {
            ty: layout.ty.clone(),
            // SAFETY: an existing edge is still protected by its input root.
            // No collection intervenes for a fresh or immediate value.
            root: unsafe { self.heap.root(slot) }?,
        })
    }

    /// Materialize after validating the exact field banks. The caller keeps all
    /// incoming edges rooted and roots the result before the next safepoint.
    fn allocate_aggregate(
        &mut self,
        tag: FieldTag,
        storage: EnumStorage,
        epoch: u64,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, Fault> {
        self.check_parkable(refs, false)?;
        if !matches!(tag, FieldTag::Tuple) {
            self.reject_host_storage(refs)?;
        }
        if let FieldTag::Enum(tag) = tag {
            let carrier = storage
                .variant(tag, [refs.len(), scalars.len()])
                .for_root_bits(usize::BITS);
            if let Some(child) = carrier.nested_child(tag) {
                let ([inner], []) = (refs, scalars) else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                return GcSlot::nested_enum(tag, child, *inner)
                    .ok_or(Fault::InvalidAggregateLayout);
            }
            if let EnumStorage::Direct(_) = carrier {
                return match (refs, scalars) {
                    ([edge], []) => Ok(*edge),
                    _ => Err(Fault::InvalidAggregateLayout),
                };
            }
            if carrier == EnumStorage::Scalar {
                let payload = match (refs, scalars) {
                    ([], []) => None,
                    ([], [bits]) => Some(*bits),
                    _ => return Err(Fault::InvalidAggregateLayout),
                };
                return GcSlot::inline_enum(tag, payload).ok_or(Fault::InvalidAggregateLayout);
            }
        }
        self.poll_tail([refs.len(), scalars.len()])?;
        // SAFETY: the verified layout fixes the tag and bank order. The
        // validated input roots keep every copied slot live through allocation
        // and no collection occurs between allocating and rooting the result.
        Ok(unsafe {
            match tag {
                FieldTag::Tuple => self.heap.alloc_tuple(refs, scalars),
                FieldTag::Struct => self.heap.alloc_struct(epoch, refs, scalars),
                FieldTag::Enum(tag) => self.heap.alloc(tag, refs, scalars),
            }
        }?)
    }
}
