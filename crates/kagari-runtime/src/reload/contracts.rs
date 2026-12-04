//! Directional preservation of authored contracts, independent of executable slots.
mod projection;

use crate::reload::{
    ReloadValidationError, contracts::projection::ModuleContracts, identity_error,
};
use kagari_bytecode::module::BytecodeModule;
use kagari_common::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_contract::types::{
    InterfaceTable, PublicItem,
    named::{
        ImplementationContract, NamedContract, NamedDeclaration,
        correspondence::DeclarationCorrespondence,
    },
};
use kagari_types::{
    declaration::{FnDecl, TypeDeclaration},
    ty::Ty,
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

pub(super) fn validate(
    previous: &[&BytecodeModule],
    candidate: &[&BytecodeModule],
    cancel: &CancellationToken,
) -> Result<(), ReloadValidationError> {
    let mut correspondence = DeclarationCorrespondence::new();
    let old_types = correspondence
        .import(
            &nominal_declarations(previous)?,
            inventory(previous.iter().copied()),
            cancel,
        )
        .map_err(identity_error)?;
    let new_types = correspondence
        .import(
            &nominal_declarations(candidate)?,
            inventory(candidate.iter().copied()),
            cancel,
        )
        .map_err(identity_error)?;
    let old_types = old_types
        .iter()
        .map(|record| record.declaration.clone())
        .collect::<HashSet<_>>();
    let new_types = new_types
        .iter()
        .map(|record| record.declaration.clone())
        .collect::<HashSet<_>>();
    let old = correspondence
        .import(
            &previous
                .iter()
                .map(|module| ModuleContracts::prepare(module))
                .collect::<Vec<_>>(),
            inventory(previous.iter().copied()),
            cancel,
        )
        .map_err(identity_error)?;
    let new = correspondence
        .import(
            &candidate
                .iter()
                .map(|module| ModuleContracts::prepare(module))
                .collect::<Vec<_>>(),
            inventory(candidate.iter().copied()),
            cancel,
        )
        .map_err(identity_error)?;

    let old_modules = old
        .iter()
        .map(|module| (&module.identity, module))
        .collect::<HashMap<_, _>>();
    let new_modules = new
        .iter()
        .map(|module| (&module.identity, module))
        .collect::<HashMap<_, _>>();
    let old_impls = old
        .iter()
        .flat_map(|module| &module.named_declarations)
        .filter_map(|record| {
            matches!(record.contract, NamedContract::Implementation(_))
                .then_some(record.declaration.clone())
        })
        .collect::<HashSet<_>>();
    for module in &new {
        for record in &module.named_declarations {
            if let NamedContract::Implementation(header) = &record.contract
                && header.trait_type.is_some()
                && !old_impls.contains(&record.declaration)
            {
                let nominal = match &header.receiver {
                    Ty::Struct(nominal) | Ty::Enum(nominal) | Ty::NativeObject(nominal) => {
                        Some(nominal.declaration.clone())
                    }
                    Ty::Host(id) => Some(id.clone()),
                    _ => None,
                };
                if nominal.is_none_or(|id| old_types.contains(&id) || !new_types.contains(&id)) {
                    return Err(changed(record.declaration.clone()));
                }
            }
        }
    }
    let same_module_indices = old.len() <= new.len()
        && old
            .iter()
            .zip(&new)
            .all(|(left, right)| left.identity == right.identity);
    for (identity, previous) in old_modules {
        let candidate = new_modules.get(identity).ok_or_else(invalid)?;
        preserve_ambiguous(previous, candidate, same_module_indices)?;
        preserve(
            &previous.named_declarations,
            &candidate.named_declarations,
            |record| record.declaration.clone(),
        )?;
        preserve(
            &previous.private_types,
            &candidate.private_types,
            |record| record.declaration.clone(),
        )?;
        preserve(
            &previous.trait_contracts,
            &candidate.trait_contracts,
            |record| record.declaration.clone(),
        )?;
        preserve(
            &previous.native_declarations,
            &candidate.native_declarations,
            |record| record.declaration.clone(),
        )?;
        for slot in &previous.statics {
            let candidate = candidate
                .statics
                .iter()
                .find(|other| other.declaration == slot.declaration);
            if candidate.is_none_or(|other| *other != *slot) {
                return Err(changed(slot.declaration.clone()));
            }
        }
        for item in &previous.public_items {
            match item {
                PublicItem::InterfaceTable(table) => {
                    let candidate = candidate
                        .public_items
                        .iter()
                        .find_map(|item| match item {
                            PublicItem::InterfaceTable(other)
                                if other.declaration == table.declaration =>
                            {
                                Some(other.as_ref())
                            }
                            _ => None,
                        })
                        .ok_or_else(invalid)?;
                    if !interface_preserved(table, candidate) {
                        return Err(invalid());
                    }
                }
                PublicItem::InherentTable(table) => {
                    // Equivalent inherent blocks form one authored owner. Members
                    // may be split or merged without changing their identities.
                    let methods = candidate
                        .public_items
                        .iter()
                        .filter_map(|item| match item {
                            PublicItem::InherentTable(other)
                                if other.declaration == table.declaration =>
                            {
                                Some(&other.methods)
                            }
                            _ => None,
                        })
                        .flatten()
                        .collect::<Vec<_>>();
                    if table
                        .methods
                        .iter()
                        .any(|method| !methods.contains(&method))
                    {
                        return Err(invalid());
                    }
                }
                _ if !candidate.public_items.contains(item) => return Err(invalid()),
                _ => {}
            }
        }
        if previous
            .paths
            .iter()
            .any(|path| !candidate.paths.contains(path))
        {
            return Err(ReloadValidationError::PathFingerprintMismatch);
        }
    }
    Ok(())
}

// Public TypeDef identities are implicit names, so an unused nongeneric type may
// have no explicit reference in the module. Import its verified ID as well rather
// than trying to reconstruct it from an incomplete comparison scope.
fn nominal_declarations(
    modules: &[&BytecodeModule],
) -> Result<Vec<TypeDeclaration>, ReloadValidationError> {
    let mut declarations = Vec::new();
    for module in modules {
        declarations.extend(module.private_types.iter().cloned());
        for item in &module.public_items {
            if let PublicItem::Type(ty) = item {
                let root = DefinitionId::root(module.identity.clone()).map_err(|_| invalid())?;
                declarations.push(TypeDeclaration {
                    declaration: root
                        .child(ty.kind.definition_kind(), &ty.name, 0)
                        .map_err(|_| invalid())?,
                    definition: ty.clone(),
                });
            }
        }
    }
    Ok(declarations)
}

pub(super) fn inventory<'a>(
    modules: impl IntoIterator<Item = &'a BytecodeModule>,
) -> impl Iterator<Item = NamedDeclaration> {
    modules.into_iter().flat_map(|module| {
        module
            .named_declarations
            .iter()
            .cloned()
            .chain(module.public_items.iter().filter_map(|item| {
                let PublicItem::InterfaceTable(table) = item else {
                    return None;
                };
                table.bridge?;
                Some(NamedDeclaration {
                    declaration: table.declaration.clone(),
                    visibility: Visibility::Private,
                    ambiguous_local_body: None,
                    contract: NamedContract::Implementation(ImplementationContract {
                        bridge: table.bridge,
                        generic_params: table.generic_params.clone(),
                        bounds: table.bounds.clone(),
                        receiver: table.for_type.clone(),
                        trait_type: Some(table.trait_type.clone()),
                    }),
                })
            }))
    })
}

fn preserve_ambiguous(
    previous: &ModuleContracts,
    candidate: &ModuleContracts,
    same_module_indices: bool,
) -> Result<(), ReloadValidationError> {
    let Some(previous_evidence) = previous.ambiguous.first() else {
        return Ok(());
    };
    let candidate = candidate.ambiguous.first().ok_or_else(invalid)?;
    let mut owners = HashSet::new();
    for record in &previous.named_declarations {
        if record.ambiguous_local_body.is_some() {
            owners.insert(record.declaration.parent().ok_or_else(invalid)?.clone());
        }
    }
    for owner in owners {
        // Exact indexed evidence is deliberately conservative: if unrelated edits
        // renumber an operand table, unchanged text alone cannot establish which
        // same-name local an old operand denotes. Do not guess correspondence.
        if !same_module_indices || !candidate.preserves(previous_evidence, &owner) {
            return Err(changed(owner));
        }
    }
    Ok(())
}

fn interface_preserved(previous: &InterfaceTable, candidate: &InterfaceTable) -> bool {
    previous.associated_type_families == candidate.associated_type_families
        && previous.associated_consts == candidate.associated_consts
        && previous.bridge == candidate.bridge
        && previous.generic_params == candidate.generic_params
        && previous.bounds == candidate.bounds
        && previous.trait_type == candidate.trait_type
        && previous.for_type == candidate.for_type
        && same_methods(&previous.methods, &candidate.methods)
}

fn same_methods(previous: &[FnDecl], candidate: &[FnDecl]) -> bool {
    previous.len() == candidate.len() && previous.iter().all(|method| candidate.contains(method))
}

fn preserve<T: PartialEq>(
    previous: &[T],
    candidate: &[T],
    declaration: impl Fn(&T) -> DefinitionId,
) -> Result<(), ReloadValidationError> {
    let mut current = HashMap::new();
    for record in candidate {
        let id = declaration(record);
        if let Some(other) = current.insert(id.clone(), record)
            && other != record
        {
            return Err(changed(id));
        }
    }
    for record in previous {
        let id = declaration(record);
        if current.get(&id).copied() != Some(record) {
            return Err(changed(id));
        }
    }
    Ok(())
}

fn changed(id: DefinitionId) -> ReloadValidationError {
    let name = id
        .segments()
        .iter()
        .map(|part| part.name)
        .collect::<Vec<_>>()
        .join("::");
    let declaration = format!("{}::{name}", id.module());
    ReloadValidationError::DeclarationContractMismatch { declaration }
}

fn invalid() -> ReloadValidationError {
    ReloadValidationError::PublicAbiFingerprintMismatch
}
