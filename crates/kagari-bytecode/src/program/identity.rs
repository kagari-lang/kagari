//! Declaration membership for standalone and linked executable verification.
use crate::{module::BytecodeModule, verifier::BytecodeVerificationError};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::MAX_PORTABLE_IDENTITY_RECORDS,
    },
};
use kagari_contract::{
    types::identity::{AbiDeclarations, validate_membership},
    updates::UpdateEvidence,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub(super) type Declarations = HashSet<DefinitionId>;

pub(crate) fn validate_local(
    module: &BytecodeModule,
    cancel: &CancellationToken,
) -> Result<(), BytecodeVerificationError> {
    let mut remaining = MAX_PORTABLE_IDENTITY_RECORDS;
    let declarations = collect(module, &mut remaining, cancel)?;
    validate_membership(module, &declarations, &HashSet::new(), cancel).map_err(verification_error)
}

pub(super) fn collect(
    module: &BytecodeModule,
    remaining: &mut usize,
    cancel: &CancellationToken,
) -> Result<Declarations, BytecodeVerificationError> {
    check_cancel(cancel).map_err(verification_error)?;
    if *remaining == 0 {
        return Err(BytecodeVerificationError::InvalidPublicAbi);
    }
    let mut declarations = AbiDeclarations {
        public_items: &module.public_items,
        private_types: &module.private_types,
        named_declarations: &module.named_declarations,
        trait_contracts: &module.trait_contracts,
        native_declarations: &module.native_declarations,
    }
    .collect(&module.identity, cancel)
    .map_err(verification_error)?;
    charge(remaining, declarations.len())?;
    let mut add = |id: &DefinitionId| -> Result<(), BytecodeVerificationError> {
        if !declarations.contains(id) {
            charge(remaining, 1)?;
            declarations.insert(id.clone());
        }
        Ok(())
    };
    for function in &module.functions {
        check_cancel(cancel).map_err(verification_error)?;
        if let Some(identity) = &function.identity
            && identity.generated.is_none()
            && identity.declaration.kind() != Some(DefinitionKind::Static)
        {
            add(&identity.declaration)?;
        }
    }
    for slot in &module.module_slots {
        check_cancel(cancel).map_err(verification_error)?;
        if slot.contract.supplier == module.identity {
            add(&slot.contract.declaration)?;
        }
    }
    for function in &module.functions {
        check_cancel(cancel).map_err(verification_error)?;
        if let Some(identity) = &function.identity
            && identity.generated.is_none()
            && !identity.declaration.parent().is_some_and(|parent| {
                declarations.contains(parent)
                    && (identity.declaration.kind() != Some(DefinitionKind::Method)
                        || !parent.is_root())
            })
        {
            return Err(BytecodeVerificationError::InvalidFunctionIdentity {
                function: function.id,
            });
        }
    }
    Ok(declarations)
}

fn charge(remaining: &mut usize, count: usize) -> Result<(), BytecodeVerificationError> {
    *remaining = remaining
        .checked_sub(count)
        .ok_or(BytecodeVerificationError::InvalidPublicAbi)?;
    Ok(())
}

/// Keep the declaration sets partitioned by owner rather than copying every
/// supplier's declarations into each dependent module's closure.
pub(super) fn validate_linked(
    record: &impl DefinitionReferences,
    declarations: &[Declarations],
    owners: &HashMap<&ModuleIdentity, usize>,
    visible: impl Fn(usize) -> bool,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    record.visit_definition_ids(
        &mut |id| check_reference(id, declarations, owners, &visible, cancel),
        cancel,
    )
}

fn check_reference(
    id: &DefinitionId,
    declarations: &[Declarations],
    owners: &HashMap<&ModuleIdentity, usize>,
    visible: impl Fn(usize) -> bool,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let owner = *owners
        .get(id.module())
        .ok_or(DefinitionReferenceError::InvalidContract)?;
    if !visible(owner) || !declarations[owner].contains(id) {
        return Err(DefinitionReferenceError::InvalidContract);
    }
    Ok(())
}

/// Publication admission has reconciled owner records and bounded the evidence.
/// Body references use the placement's scope; source recipe facts use the authored scope.
pub(super) fn validate_evidence(
    evidence: &UpdateEvidence,
    declarations: &[Declarations],
    owners: &HashMap<&ModuleIdentity, usize>,
    scopes: &[Arc<[usize]>],
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let scope_for = |module: &ModuleIdentity| -> Result<&[usize], DefinitionReferenceError> {
        let index = *owners
            .get(module)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        Ok(&scopes[index])
    };
    let all = |_| true;
    if let Some(manifest) = &evidence.source_manifest {
        validate_linked(manifest, declarations, owners, all, cancel)?;
    }
    for source in &evidence.sources {
        let scope = scope_for(source.declaration.module())?;
        let visible = |owner| scope.binary_search(&owner).is_ok();
        check_reference(&source.declaration, declarations, owners, visible, cancel)?;
        if let Some(generic) = &source.generic {
            validate_linked(generic, declarations, owners, visible, cancel)?;
        }
        validate_linked(&source.inputs, declarations, owners, visible, cancel)?;
        validate_linked(&source.calls, declarations, owners, visible, cancel)?;
        // Materialized defaults can place bodies outside the authored source's scope.
        validate_linked(&source.bodies, declarations, owners, all, cancel)?;
    }
    for body in &evidence.bodies {
        let scope = scope_for(body.requirement.origin.declaration.module())?;
        let visible = |owner| scope.binary_search(&owner).is_ok();
        validate_linked(body, declarations, owners, visible, cancel)?;
    }
    validate_linked(&evidence.initializers, declarations, owners, all, cancel)?;
    validate_linked(&evidence.targets, declarations, owners, all, cancel)?;
    validate_linked(&evidence.selections, declarations, owners, all, cancel)
}

pub(super) fn verification_error(error: DefinitionReferenceError) -> BytecodeVerificationError {
    match error {
        DefinitionReferenceError::Cancelled => BytecodeVerificationError::Cancelled,
        _ => BytecodeVerificationError::InvalidPublicAbi,
    }
}
