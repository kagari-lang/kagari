//! External dependencies retain the original common type schema and identity.
//! Local validation proves shape; linked validation proves the defining provider.
use crate::declarations::{TypeDeclaration, TypeDef, TypeDefKind};
use crate::exec_types::identity::last_segment;
use crate::{
    exec_types::{PublicItem, verify},
    layout::LayoutValidationError,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use std::{collections::BTreeSet, slice};

/// Check the same TypeDef schema validator used by public declarations, including
/// private field policy. Return the exact unique IDs checked here for dependency
/// membership validation.
pub(super) fn validate(
    types: &[TypeDeclaration],
    cancel: &CancellationToken,
) -> Result<BTreeSet<DefinitionId>, LayoutValidationError> {
    let mut ids = BTreeSet::new();
    for ty in types {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let view = &ty.declaration;
        let kind = ty.definition.kind.definition_kind();
        if !ids.insert(ty.declaration.clone())
            || !matches!(ty.definition.kind, TypeDefKind::Host(_))
            || !last_segment(view).is_some_and(|part| {
                part.kind == kind && part.name == ty.definition.name && part.occurrence == 0
            })
            || DefinitionId::root((view.module()).clone())
                .ok()
                .and_then(|root| (root).child(kind, &ty.definition.name, 0).ok())
                != Some(ty.declaration.clone())
        {
            return Err(LayoutValidationError::Invalid);
        }
        verify::validate(
            slice::from_ref(&PublicItem::Type(ty.definition.clone())),
            view.module(),
            cancel,
        )?;
    }
    Ok(ids)
}

/// Require each carried schema to equal its reachable defining module's common
/// declaration. A dependency copy cannot authorize a different field or access.
pub fn bindings_match<'declaration>(
    types: &[TypeDeclaration],
    provider: impl Fn(DefinitionId) -> Option<&'declaration TypeDef>,
    cancel: &CancellationToken,
) -> Result<bool, LayoutValidationError> {
    for ty in types {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        if provider(ty.declaration.clone()) != Some(&ty.definition) {
            return Ok(false);
        }
    }
    Ok(true)
}
