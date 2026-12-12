//! Nominal access through a live scoped Native invocation.

use std::{any::TypeId, marker::PhantomData};

use kagari_bytecode::program::SlotBank;

use crate::{
    code::aggregate::FieldTag,
    heap::{GcSlot, storage::native::lanes::LaneValue},
    native::{
        binding::{NativeEnum, NativeFault, NativeStruct, ReferenceType},
        generic::{
            PreparedValue,
            nominal::{Shape, Variant},
        },
        payload::NativeData,
    },
    vm::{Fault, Returned, aggregate::read_field},
};

use super::{Brand, GenericCtx, GenericValue, PendingRoot, capture, is_unit, type_mismatch};

/// A variant of one exact application, usable by this call and its child scopes.
/// Fields retain their checked types and positions even when several have the same bank.
pub struct GenericVariant<'scope> {
    scope: u64,
    brand: Brand<'scope>,
    owner: &'scope PreparedValue,
    tag: u16,
    variants: usize,
    layout: &'scope Variant,
}

impl GenericVariant<'_> {
    /// Declared variant name, independent of the runtime tag assignment.
    pub fn name(&self) -> &str {
        &self.layout.name
    }
}

#[allow(private_bounds, reason = "Native nominal carriers are sealed")]
impl<'scope> GenericCtx<'scope, '_> {
    /// Resolve a variant once by its declared name, from the linked provider signature.
    pub fn enum_variant<S, A>(&self, name: &str) -> Result<GenericVariant<'scope>, NativeFault>
    where
        NativeEnum<S, A>: ReferenceType,
    {
        self.check_cancel()?;
        let layout = self
            .prepared
            .nominals
            .get(&TypeId::of::<NativeEnum<S, A>>())
            .ok_or_else(type_mismatch)?;
        let Shape::Enum(variants) = &layout.shape else {
            return Err(type_mismatch());
        };
        for (index, variant) in variants.iter().enumerate() {
            self.check_cancel()?;
            if variant.name == name {
                return Ok(GenericVariant {
                    scope: self.scope.id,
                    brand: PhantomData,
                    owner: &layout.owner,
                    tag: u16::try_from(index).map_err(|_| Fault::InvalidAggregateLayout)?,
                    variants: variants.len(),
                    layout: variant,
                });
            }
        }
        Err(NativeFault::Failed("Native enum variant is not declared"))
    }

    /// Inspect the active variant of an admitted enum, without copying its payload.
    pub fn enum_case<S, A>(
        &self,
        value: &GenericValue<'_>,
    ) -> Result<GenericVariant<'scope>, NativeFault>
    where
        NativeEnum<S, A>: ReferenceType,
    {
        let layout = self
            .prepared
            .nominals
            .get(&TypeId::of::<NativeEnum<S, A>>())
            .ok_or_else(type_mismatch)?;
        let Shape::Enum(variants) = &layout.shape else {
            return Err(type_mismatch());
        };
        let tag = self.enum_tag(value, &layout.owner)?;
        let variant = variants
            .get(usize::from(tag))
            .ok_or(Fault::InvalidAggregateLayout)?;
        Ok(GenericVariant {
            scope: self.scope.id,
            brand: PhantomData,
            owner: &layout.owner,
            tag,
            variants: variants.len(),
            layout: variant,
        })
    }

    fn check_variant(&self, variant: &GenericVariant<'_>) -> Result<(), NativeFault> {
        self.execution.check_reentry_failure()?;
        if !self.scope.active(variant.scope) {
            return Err(type_mismatch());
        }
        Ok(())
    }

    fn receiver(
        &self,
        value: &GenericValue<'_>,
        owner: &PreparedValue,
    ) -> Result<GcSlot, NativeFault> {
        let LaneValue::Ref(index) = self.checked_value(value, owner)? else {
            return Err(type_mismatch());
        };
        Ok(self.execution.heap.scoped_slot(index))
    }

    fn enum_tag(
        &self,
        value: &GenericValue<'_>,
        owner: &PreparedValue,
    ) -> Result<u16, NativeFault> {
        let slot = self.receiver(value, owner)?;
        // SAFETY: the active root and exact enum token were checked above.
        Ok(unsafe { self.execution.heap.layout_tag(slot) }?)
    }

    /// Check a variant without copying its payload or leasing a persistent root.
    pub fn enum_is_variant(
        &self,
        value: &GenericValue<'_>,
        variant: &GenericVariant<'_>,
    ) -> Result<bool, NativeFault> {
        self.check_variant(variant)?;
        let tag = self.enum_tag(value, variant.owner)?;
        if usize::from(tag) >= variant.variants {
            return Err(Fault::InvalidAggregateLayout.into());
        }
        Ok(tag == variant.tag)
    }

    /// Read one field of the expected variant and protect it in the current scope.
    pub fn enum_field(
        &mut self,
        value: &GenericValue<'_>,
        variant: &GenericVariant<'_>,
        index: usize,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.check_variant(variant)?;
        let slot = self.receiver(value, variant.owner)?;
        let field = variant
            .layout
            .fields
            .get(index)
            .ok_or(Fault::InvalidAggregateLayout)?;
        let mut root = PendingRoot::new(self.execution, field.bank == SlotBank::Ref)?;
        // SAFETY: the receiver stays rooted and the coordinate comes from the
        // checked application. read_field verifies the tag before accessing the tail.
        let value = unsafe {
            read_field(
                root.execution.heap,
                slot,
                FieldTag::Enum(variant.tag),
                field.bank,
                field.offset,
            )
        }?;
        let value = if is_unit(&field.value.ty) {
            Returned::Unit
        } else {
            value
        };
        let data = capture(&mut root, &field.value, value)?;
        drop(root);
        Ok(self.mint(data))
    }

    /// Allocate registered managed storage for one declared variant payload.
    pub fn alloc_enum_field<T: NativeData>(
        &mut self,
        variant: &GenericVariant<'_>,
        index: usize,
        data: T,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.check_variant(variant)?;
        let field = variant
            .layout
            .fields
            .get(index)
            .ok_or(Fault::InvalidAggregateLayout)?;
        self.alloc_prepared(&field.value, data)
    }

    /// Construct a variant from its exact fields in declaration order.
    pub fn construct_enum<const N: usize>(
        &mut self,
        variant: &GenericVariant<'_>,
        values: [&GenericValue<'_>; N],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.check_variant(variant)?;
        if variant.layout.fields.len() != N {
            return Err(Fault::InvalidAggregateLayout.into());
        }
        self.construct(
            variant.owner,
            FieldTag::Enum(variant.tag),
            variant.layout.reports_failure,
            variant.layout.fields.iter().map(|field| &field.value),
            values,
        )
    }

    /// Construct a public-field struct. Supply every field by name in declaration order.
    pub fn construct_struct<S, A, const N: usize>(
        &mut self,
        fields: [(&str, &GenericValue<'_>); N],
    ) -> Result<GenericValue<'scope>, NativeFault>
    where
        NativeStruct<S, A>: ReferenceType,
    {
        self.check_cancel()?;
        let layout = self
            .prepared
            .nominals
            .get(&TypeId::of::<NativeStruct<S, A>>())
            .ok_or_else(type_mismatch)?;
        let Shape::Struct(members) = &layout.shape else {
            return Err(type_mismatch());
        };
        if members.len() != N
            || members
                .iter()
                .zip(fields)
                .any(|((expected, _), (name, _))| expected != name)
        {
            return Err(Fault::InvalidAggregateLayout.into());
        }
        self.construct(
            &layout.owner,
            FieldTag::Struct,
            false,
            members.iter().map(|(_, value)| value),
            fields.map(|(_, value)| value),
        )
    }

    fn construct<'a, const N: usize>(
        &mut self,
        owner: &PreparedValue,
        tag: FieldTag,
        reports_failure: bool,
        types: impl ExactSizeIterator<Item = &'a PreparedValue>,
        values: [&GenericValue<'_>; N],
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.check_cancel()?;
        let mut refs = [GcSlot::NULL; N];
        let mut scalars = [0; N];
        let (mut r, mut s) = (0, 0);
        for (expected, value) in types.zip(values) {
            match self.checked_value(value, expected)? {
                LaneValue::Ref(index) => {
                    refs[r] = self.execution.heap.scoped_slot(index);
                    r += 1;
                }
                LaneValue::Scalar(bits) => {
                    scalars[s] = bits;
                    s += 1;
                }
                LaneValue::Unit => s += 1,
            }
        }
        let mut root = PendingRoot::new(self.execution, true)?;
        let slot =
            root.execution
                .allocate_aggregate(tag, reports_failure, &refs[..r], &scalars[..s])?;
        let data = capture(&mut root, owner, Returned::Ref(slot))?;
        drop(root);
        Ok(self.mint(data))
    }

    /// Test object identity while both references remain protected by active scopes.
    pub fn same_reference(
        &self,
        left: &GenericValue<'_>,
        right: &GenericValue<'_>,
    ) -> Result<bool, NativeFault> {
        let (LaneValue::Ref(a), LaneValue::Ref(b)) = (self.carrier(left)?, self.carrier(right)?)
        else {
            return Err(type_mismatch());
        };
        let heap = &self.execution.heap;
        Ok(heap.scoped_slot(a) == heap.scoped_slot(b))
    }
}
