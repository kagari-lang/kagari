//! Match public and private layouts to declaration-owned field and variant contracts.
use crate::{
    declarations::{TypeDef, TypeDefKind},
    exec_types::proofs::ProofCatalog,
    layout::{EnumLayout, StructLayout},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::ty::{
    Ty,
    matching::matches_except_projections,
    substitution::{TypeSubstitution, TypeTransformError},
};

fn arguments_match(ty: &TypeDef, arguments: &[Ty]) -> bool {
    arguments.len() == ty.generic_params.len()
        && arguments.iter().all(Ty::within_wire_limits)
        && (arguments.iter().all(Ty::is_concrete)
            || arguments
                .iter()
                .zip(&ty.generic_params)
                .all(|(argument, parameter)| argument == &parameter.as_type()))
}

fn member_matches(
    member: &DefinitionId,
    owner: &DefinitionId,
    kind: DefinitionKind,
    name: &str,
) -> bool {
    member.parent() == Some(owner)
        && member.kind() == Some(kind)
        && member.name() == Some(name)
        && member.occurrence() == Some(0)
}

/// Local validation has no authority over implementations in other modules.
/// A closed field projection must be rechecked in the linked dependency scope.
/// Native storage requiring a literal contract never depends on a projection.
#[derive(Clone, Copy)]
pub enum FieldProof<'a> {
    Local,
    Linked(&'a ProofCatalog<'a>),
    Exact,
}

/// Match a layout to one exact declaration, including each ordered field ID.
pub fn struct_matches(
    layout: &StructLayout,
    ty: &TypeDef,
    proof: FieldProof<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    if ty.kind != TypeDefKind::Struct
        || !arguments_match(ty, &layout.arguments)
        || layout.fields.len() != ty.fields.len()
    {
        return Ok(false);
    }
    let substitution = TypeSubstitution::for_owner(&layout.declaration, &layout.arguments);
    for (field, declared) in layout.fields.iter().zip(&ty.fields) {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if !member_matches(
            &field.declaration,
            &layout.declaration,
            DefinitionKind::Field,
            &declared.name,
        ) || field.name != declared.name
            || field.visibility != declared.visibility
            || field.mutable != declared.mutable
        {
            return Ok(false);
        }
        let expected = substitution.apply(&declared.ty, cancel)?;
        if expected.contains_projection() && layout.arguments.iter().all(Ty::is_concrete) {
            if !field.ty.is_concrete() {
                return Ok(false);
            }
            let matches = match proof {
                FieldProof::Local => matches_except_projections(&expected, &field.ty, cancel)?,
                FieldProof::Linked(catalog) => catalog.normalize(&expected, cancel)? == field.ty,
                FieldProof::Exact => false,
            };
            if !matches {
                return Ok(false);
            }
        } else if expected != field.ty {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Check that a concrete enum layout realizes its exact authored declaration.
pub fn enum_matches(layout: &EnumLayout, ty: &TypeDef, cancel: &CancellationToken) -> bool {
    if ty.kind != TypeDefKind::Enum
        || !arguments_match(ty, &layout.arguments)
        || layout.variants.len() != ty.variants.len()
    {
        return false;
    }
    let substitution = TypeSubstitution::for_owner(&layout.declaration, &layout.arguments);
    layout
        .variants
        .iter()
        .zip(&ty.variants)
        .all(|(variant, declared)| {
            cancel.check().is_ok()
                && member_matches(
                    &variant.declaration,
                    &layout.declaration,
                    DefinitionKind::Variant,
                    &declared.name,
                )
                && variant.shape == declared.shape
                && variant.payload.len() == declared.payload.len()
                && variant
                    .payload
                    .iter()
                    .zip(&declared.payload)
                    .all(|(value, declared)| {
                        substitution.apply(declared, cancel).ok().as_ref() == Some(value)
                    })
        })
}
