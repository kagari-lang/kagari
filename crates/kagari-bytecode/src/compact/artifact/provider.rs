//! Source-free provider evidence for offline Compact image generation.

#[cfg(test)]
mod tests;

use crate::compact::{program::CompactModule, verify::VerifiedCompactProgram};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, callable::CallableImplementation,
        executable::ExecutableModule,
    },
    exec_types::PublicItem,
    native_import::foundation::FoundationNative,
};
use kagari_types::language::binding::future_declaration;
use std::collections::BTreeSet;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProviderEvidenceError {
    #[error("repeated Compact provider owner: {0}")]
    DuplicateOwner(ModuleIdentity),
    #[error("missing Compact provider owner: {0}")]
    MissingOwner(ModuleIdentity),
    #[error("invalid Compact provider type identity")]
    InvalidTypeIdentity,
    #[error("Compact provider projection cancelled")]
    Cancelled,
}

/// Project callback-free contracts from the exact selected owners in a verified product.
///
/// Dependencies and re-exports do not select owners. Each selected owner must exist
/// and be requested once, even if it contributes no records. Nonempty results are
/// returned in product module order. Cancellation and invalid selections return no
/// partial evidence.
///
/// Native imports and non-self binding placements are not authored provider declarations.
/// Like bundled Core evidence, this excludes reserved Foundation callables and Future
/// storage, which are provided by the engine. Only local Host field descriptors are
/// carried; this does not recover unused registrations or prove any adapter is installed.
/// Verification establishes consistency, not that the product came from the intended source.
pub fn project<'a>(
    verified: &VerifiedCompactProgram,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    cancel: &CancellationToken,
) -> Result<Vec<ExecutableModule>, ProviderEvidenceError> {
    check_cancel(cancel)?;
    let mut pending = BTreeSet::new();
    for owner in owners {
        check_cancel(cancel)?;
        if !pending.insert(owner) {
            return Err(ProviderEvidenceError::DuplicateOwner(owner.clone()));
        }
    }
    let future = future_declaration();
    let mut evidence = Vec::new();
    for module in &verified.program().modules {
        check_cancel(cancel)?;
        if pending.remove(&module.identity)
            && let Some(record) = project_module(module, &future, cancel)?
        {
            evidence.push(record);
        }
    }
    check_cancel(cancel)?;
    if let Some(owner) = pending.first() {
        return Err(ProviderEvidenceError::MissingOwner((*owner).clone()));
    }
    Ok(evidence)
}

fn project_module(
    module: &CompactModule,
    future: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<ExecutableModule>, ProviderEvidenceError> {
    let mut evidence = ExecutableModule {
        identity: module.identity.clone(),
        native_declarations: Vec::new(),
        native_storage: Vec::new(),
        host_schemas: Vec::new(),
        host_fields: Vec::new(),
    };
    // The verifier already checks table uniqueness and declaration ownership.
    for declaration in &module.contract.native_declarations {
        check_cancel(cancel)?;
        let id = &declaration.declaration;
        if matches!(&declaration.function.implementation, CallableImplementation::Native(binding) if binding == id)
            && FoundationNative::for_id(id).is_none()
        {
            evidence.native_declarations.push(declaration.clone());
        }
    }
    let invalid = ProviderEvidenceError::InvalidTypeIdentity;
    let root = DefinitionId::root(module.identity.clone()).map_err(|_| invalid)?;
    for item in &module.contract.public_items {
        check_cancel(cancel)?;
        if let PublicItem::Type(definition) = item
            && matches!(
                definition.kind,
                TypeDefKind::NativeStorage(_) | TypeDefKind::Host(_)
            )
        {
            let id = root
                .child(definition.kind.definition_kind(), &definition.name, 0)
                .map_err(|_| ProviderEvidenceError::InvalidTypeIdentity)?;
            push_type(&mut evidence, &id, definition, future);
        }
    }
    for ty in &module.contract.private_types {
        check_cancel(cancel)?;
        push_type(&mut evidence, &ty.declaration, &ty.definition, future);
    }
    for field in &module.host_fields {
        check_cancel(cancel)?;
        if field.owner().module() == &module.identity {
            evidence.host_fields.push(field.clone());
        }
    }
    Ok((!evidence.native_declarations.is_empty()
        || !evidence.native_storage.is_empty()
        || !evidence.host_schemas.is_empty()
        || !evidence.host_fields.is_empty())
    .then_some(evidence))
}

fn push_type(
    evidence: &mut ExecutableModule,
    id: &DefinitionId,
    definition: &TypeDef,
    future: &DefinitionId,
) {
    let target = match definition.kind {
        TypeDefKind::NativeStorage(_) if id != future => &mut evidence.native_storage,
        TypeDefKind::Host(_) => &mut evidence.host_schemas,
        _ => return,
    };
    target.push(TypeDeclaration {
        declaration: id.clone(),
        definition: definition.clone(),
    });
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), ProviderEvidenceError> {
    cancel.check().map_err(|_| ProviderEvidenceError::Cancelled)
}
