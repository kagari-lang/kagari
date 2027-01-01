//! Construct and inspect exact enum applications through one Native call.

use std::marker::PhantomData;

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::verify::layout::field_position;
use kagari_exec::layout::EnumVariantLayout;
use kagari_types::ty::{Ty, TyKind};

use crate::{
    code::aggregate::{EnumContract, FieldTag},
    native::binding::{
        Managed, ManagedOutput, NativeEnum, NativeFault, NativeNominalSchema, NativeRef,
        ReferenceType, nominal_declaration,
    },
    scalar::Scalar,
    vm::{
        Fault, Returned, TypedRoot,
        aggregate::{check_variant, enum_tag, read_tail_element},
        conversion::{ConversionLayout, ConversionValue},
    },
};

use super::NativeCtx;

/// A variant name with its exact owning enum declaration.
pub struct NativeEnumVariant {
    declaration: DefinitionId,
    name: &'static str,
}

impl NativeEnumVariant {
    /// Select an authored name. The linked layout checks that it exists when
    /// the provider constructs or inspects an enum.
    pub fn new<S: NativeNominalSchema>(name: &'static str) -> Self {
        Self {
            declaration: nominal_declaration::<S>(DefinitionKind::Enum),
            name,
        }
    }
}

/// One exact payload value. A reference remains rooted for this call.
pub struct NativeEnumField<'call> {
    value: ConversionValue,
    brand: PhantomData<fn(&'call ()) -> &'call ()>,
}

impl NativeEnumField<'_> {
    /// Store a scalar with its exact script type.
    pub fn scalar<T: Scalar>(value: T) -> Self {
        Self {
            value: ConversionValue::from_scalar(value),
            brand: PhantomData,
        }
    }

    fn rooted(root: TypedRoot) -> Self {
        Self {
            value: ConversionValue::from_root(root),
            brand: PhantomData,
        }
    }
}

#[allow(private_bounds, reason = "Native carrier selection is sealed")]
impl<'call> NativeCtx<'call, '_> {
    /// Root a checked reference argument for use as a payload without copying it.
    pub fn enum_reference_field<T: ReferenceType>(
        &mut self,
        value: &NativeRef<'call, Managed<T>>,
    ) -> Result<NativeEnumField<'call>, NativeFault> {
        Ok(NativeEnumField::rooted(self.root_argument(value)?))
    }

    /// Stage an owned result as a rooted payload of another enum.
    pub fn enum_result_field<T: ReferenceType>(
        &mut self,
        value: ManagedOutput<T>,
    ) -> NativeEnumField<'call> {
        NativeEnumField::rooted(value.into_root())
    }

    /// Construct the exact enum application using the linked layout and
    /// authored payload order. Reject a foreign variant, shape, or field type.
    pub fn construct_enum<S, A, const N: usize>(
        &mut self,
        variant: &NativeEnumVariant,
        fields: [NativeEnumField<'call>; N],
    ) -> Result<ManagedOutput<NativeEnum<S, A>>, NativeFault>
    where
        NativeEnum<S, A>: ReferenceType,
    {
        let ty = NativeEnum::<S, A>::ty();
        let (ordinal, contract) = self.enum_variant(&ty, variant)?;
        let layout = self.enum_layout(ty, ordinal, &contract.variants[usize::from(ordinal)])?;
        let fields = fields.map(|field| field.value);
        let root = self.execution.conversion_construct(&layout, &fields)?;
        Ok(ManagedOutput::new(root))
    }

    /// Tell whether the checked argument has this variant of its own declaration.
    pub fn enum_is_variant<S, A>(
        &mut self,
        value: &NativeRef<'call, Managed<NativeEnum<S, A>>>,
        variant: &NativeEnumVariant,
    ) -> Result<bool, NativeFault>
    where
        NativeEnum<S, A>: ReferenceType,
    {
        let (expected, contract) = self.enum_variant(self.argument_type(value)?, variant)?;
        let slot = self.execution.scratch.refs[value.index()];
        self.execution.check_parkable(&[slot], false)?;
        // SAFETY: the exact receiver is rooted by the live argument window.
        let tag = unsafe { enum_tag(self.execution.heap, slot, contract.storage.direct_tag()) }?;
        if usize::from(tag) >= contract.variants.len() {
            return Err(Fault::InvalidAggregateLayout.into());
        }
        Ok(tag == expected)
    }

    /// Copy the exact scalar at an authored index of the expected variant.
    pub fn enum_scalar_field<S, A, T: Scalar>(
        &mut self,
        value: &NativeRef<'call, Managed<NativeEnum<S, A>>>,
        variant: &NativeEnumVariant,
        field: usize,
    ) -> Result<T, NativeFault>
    where
        NativeEnum<S, A>: ReferenceType,
    {
        self.enum_field(value, variant, field)?
            .value
            .scalar()
            .ok_or(NativeFault::Failed(
                "Native enum field has a different scalar type",
            ))
    }

    /// Root the exact payload at an authored index without copying a reference.
    pub fn enum_field<S, A>(
        &mut self,
        value: &NativeRef<'call, Managed<NativeEnum<S, A>>>,
        variant: &NativeEnumVariant,
        field: usize,
    ) -> Result<NativeEnumField<'call>, NativeFault>
    where
        NativeEnum<S, A>: ReferenceType,
    {
        let (expected, contract) = self.enum_variant(self.argument_type(value)?, variant)?;
        let variant = &contract.variants[usize::from(expected)];
        let direct = contract.storage.direct_tag();
        let nested = contract.storage.nested_child(expected);
        let mut counts = [0; 2];
        let mut coordinate = None;
        for (index, ty) in variant.payload.iter().enumerate() {
            self.execution.check_cancel()?;
            let (bank, offset) = field_position(&mut counts, ty);
            if index == field {
                coordinate = Some((ty.clone(), bank, offset));
            }
        }
        let slot = self.execution.scratch.refs[value.index()];
        self.execution.check_parkable(&[slot], false)?;
        self.execution.check_cancel()?;
        // SAFETY: the typed receiver stays rooted in the argument window.
        // The admitted layout supplies both counts and the selected coordinate.
        // No user code or collection can intervene before rooting that child.
        let value = unsafe {
            let heap = &self.execution.heap;
            // A wrong variant takes precedence over a bad field number.
            check_variant(heap, slot, expected, direct)?;
            let Some((ty, bank, offset)) = coordinate else {
                return Err(NativeFault::Failed(
                    "Native enum field index is out of range",
                ));
            };
            let child = if direct == Some(expected) {
                Returned::Ref(slot)
            } else if let Some(child) = nested {
                Returned::Ref(
                    slot.nested_payload(expected, child)
                        .ok_or(Fault::InvalidAggregateLayout)?,
                )
            } else {
                if [
                    heap.refs(slot)?.len(),
                    heap.value_scalars(slot, &mut 0)?.len(),
                ] != counts
                {
                    return Err(Fault::InvalidAggregateLayout.into());
                }
                read_tail_element(heap, slot, bank, offset)?.ok_or(Fault::InvalidAggregateLayout)?
            };
            self.execution.conversion_child(&ty, child)?
        };
        Ok(NativeEnumField {
            value,
            brand: PhantomData,
        })
    }

    fn enum_variant(
        &self,
        ty: &Ty,
        variant: &NativeEnumVariant,
    ) -> Result<(u16, &EnumContract), NativeFault> {
        let TyKind::Enum(nominal) = ty.kind() else {
            return Err(Fault::InvalidAggregateLayout.into());
        };
        if nominal.declaration != variant.declaration {
            return Err(NativeFault::Failed(
                "Native enum variant belongs to a different declaration",
            ));
        }
        let contract = self
            .execution
            .native_descriptors()
            .aggregates
            .enumeration(ty)
            .map_err(|_| Fault::InvalidAggregateLayout)?;
        for (index, candidate) in contract.variants.iter().enumerate() {
            self.execution.check_cancel()?;
            if candidate.declaration.name() == Some(variant.name) {
                let ordinal = u16::try_from(index).map_err(|_| Fault::InvalidAggregateLayout)?;
                return Ok((ordinal, contract));
            }
        }
        Err(NativeFault::Failed("Native enum variant is not declared"))
    }

    fn enum_layout(
        &self,
        ty: Ty,
        ordinal: u16,
        variant: &EnumVariantLayout,
    ) -> Result<ConversionLayout, Fault> {
        ConversionLayout::new(
            ty,
            FieldTag::Enum(ordinal),
            variant.payload.iter().cloned(),
            &self.execution.native_descriptors().storage_layouts,
            self.execution.cancel,
        )
    }
}
