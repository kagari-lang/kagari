//! Complete dependencies and portable trait requirements before candidate verification.

use super::SourceProgramError;
use crate::source::lower::MirLoweringError;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_contract::declarations::{TraitDef, callable::CallableImplementation};
use kagari_contract::types::{PublicItem, TraitContract};
use kagari_mir::function::MirModule;
use kagari_types::language::Protocol;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn attach(
    modules: &mut [MirModule],
    cancel: &CancellationToken,
) -> Result<(), SourceProgramError> {
    let error = |module: &ModuleIdentity, error: MirLoweringError| SourceProgramError::Lowering {
        module: Box::new(module.clone()),
        error,
    };
    let mut owners = HashMap::new();
    let source_owners: HashSet<_> = modules.iter().map(|module| &module.identity).collect();
    for module in modules.iter() {
        let root = DefinitionId::root(module.identity.clone())
            .map_err(|e| error(&module.identity, e.into()))?;
        for item in &module.abi.public_items {
            check_cancel(cancel).map_err(|e| error(&module.identity, e.into()))?;
            if let PublicItem::Trait(abi) = item {
                let id = root
                    .child(DefinitionKind::Trait, &abi.name, 0)
                    .map_err(|e| error(&module.identity, e.into()))?;
                owners.insert(id, abi);
            }
        }
        for contract in &module.abi.trait_contracts {
            owners.insert(contract.declaration.clone(), &contract.abi);
        }
    }
    let mut products = Vec::with_capacity(modules.len());
    for module in modules.iter() {
        products.push(
            collect(module, &owners, &source_owners, cancel)
                .map_err(|e| error(&module.identity, e))?,
        );
    }
    for (module, (references, dependencies)) in modules.iter_mut().zip(products) {
        module.abi.trait_references = references;
        module.dependencies = dependencies;
    }
    Ok(())
}

fn collect(
    module: &MirModule,
    owners: &HashMap<DefinitionId, &TraitDef>,
    source_owners: &HashSet<&ModuleIdentity>,
    cancel: &CancellationToken,
) -> Result<(Vec<TraitContract>, Vec<ModuleIdentity>), MirLoweringError> {
    let mut required = HashSet::new();
    let mut dependencies: BTreeSet<_> = module.dependencies.iter().cloned().collect();
    let mut retain_owner = |owner: &ModuleIdentity| {
        if owner != &module.identity && source_owners.contains(owner) {
            dependencies.insert(owner.clone());
        }
    };
    // Scan the actual products before attaching requirements. This includes every
    // ABI bound and Native callable operation, plus uses from instantiated MIR.
    // Generic arguments and witnesses can also introduce module dependencies.
    module.visit_definition_ids(
        &mut |id| {
            let owner = id.module();
            if owner != &module.identity {
                retain_owner(owner);
                if let Some(id) = enclosing_trait(id) {
                    required.insert(id);
                }
            }
            Ok(())
        },
        cancel,
    )?;
    let mut references = Vec::new();
    for id in required {
        check_cancel(cancel)?;
        // Protocols and Native adapters have separate executable contracts. The
        // portable source-trait expectation cannot authorize their dispatch.
        if Protocol::from_definition(&id).is_some() {
            continue;
        }
        let abi = owners
            .get(&id)
            .copied()
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        if abi.conversion_adapter.is_none()
            && abi.methods.iter().all(|method| {
                method.host_policy.is_none()
                    && !matches!(method.implementation, CallableImplementation::Native(_))
            })
        {
            references.push(TraitContract {
                declaration: id,
                abi: abi.clone(),
            });
        }
    }

    // These records can mention additional owners, but those mentions aren't
    // independent uses by the importer. Complete only the dependency edges.
    for reference in &references {
        reference.visit_definition_ids(
            &mut |id| {
                retain_owner(id.module());
                Ok(())
            },
            cancel,
        )?;
    }
    references.sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
    Ok((references, dependencies.into_iter().collect()))
}

/// A use may name just a method, an associated member, or a binder below one.
fn enclosing_trait(mut id: &DefinitionId) -> Option<DefinitionId> {
    loop {
        if id.kind() == Some(DefinitionKind::Trait) {
            return Some(id.clone());
        }
        id = id.parent()?;
    }
}
