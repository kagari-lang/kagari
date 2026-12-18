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

/// Prove all declared bounds of a closed aggregate in its using module.
/// A cold declaration template keeps only its own parameter identities.
/// Resolving a member projection alone does not prove unrelated bounds.
pub fn application_bounds_hold(
    owner: &DefinitionId,
    arguments: &[Ty],
    ty: &TypeDef,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    if ty.generic_params.len() != arguments.len() {
        return Ok(false);
    }
    if !arguments.iter().all(Ty::is_concrete) {
        return Ok(arguments_match(ty, arguments));
    }
    if ty.bounds.is_empty() {
        return Ok(true);
    }
    let substitution = TypeSubstitution::for_owner(owner, arguments);
    for bound in substitution.apply_bounds(&ty.bounds, cancel)? {
        if !catalog.constraints_hold(&bound.ty, &bound.constraints, &[], cancel)? {
            return Ok(false);
        }
    }
    Ok(true)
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
/// A closed projection in a struct field or variant payload must be
/// rechecked in the linked dependency scope.
/// Native storage requiring a literal contract never depends on a projection.
#[derive(Clone, Copy)]
pub enum FieldProof<'a> {
    Local,
    Linked(&'a ProofCatalog<'a>),
    Exact,
}

impl FieldProof<'_> {
    pub(super) fn matches(
        self,
        expected: &Ty,
        actual: &Ty,
        closed: bool,
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        if !closed || !expected.contains_projection() {
            return Ok(expected == actual);
        }
        if !actual.is_concrete() {
            return Ok(false);
        }
        match self {
            Self::Local => matches_except_projections(expected, actual, cancel),
            Self::Linked(catalog) => Ok(catalog.normalize(expected, cancel)? == *actual),
            Self::Exact => Ok(false),
        }
    }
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
    let closed = layout.arguments.iter().all(Ty::is_concrete);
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
        if !proof.matches(&expected, &field.ty, closed, cancel)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Match every ordered variant, including payloads that no instruction reads.
pub fn enum_matches(
    layout: &EnumLayout,
    ty: &TypeDef,
    proof: FieldProof<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    if ty.kind != TypeDefKind::Enum
        || !arguments_match(ty, &layout.arguments)
        || layout.variants.len() != ty.variants.len()
    {
        return Ok(false);
    }
    let substitution = TypeSubstitution::for_owner(&layout.declaration, &layout.arguments);
    let closed = layout.arguments.iter().all(Ty::is_concrete);
    for (variant, declared) in layout.variants.iter().zip(&ty.variants) {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if !member_matches(
            &variant.declaration,
            &layout.declaration,
            DefinitionKind::Variant,
            &declared.name,
        ) || variant.shape != declared.shape
            || variant.payload.len() != declared.payload.len()
        {
            return Ok(false);
        }
        for (actual, template) in variant.payload.iter().zip(&declared.payload) {
            let expected = substitution.apply(template, cancel)?;
            if !proof.matches(&expected, actual, closed, cancel)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
