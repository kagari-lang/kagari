//! Retain module edges introduced by specialization before the graph is sealed.
use super::SourceProgramError;
use crate::source::lower::MirLoweringError;
use kagari_base::{cancellation::CancellationToken, identity::references::DefinitionReferences};
use kagari_mir::program::updates::planning::PlannedModule;
use std::collections::{BTreeSet, HashSet};

pub(super) fn attach(
    modules: &mut [PlannedModule],
    cancel: &CancellationToken,
) -> Result<(), SourceProgramError> {
    let owners: HashSet<_> = modules
        .iter()
        .map(|module| module.as_mir().identity.clone())
        .collect();
    for module in modules {
        let mut dependencies: BTreeSet<_> = module.as_mir().dependencies.iter().cloned().collect();
        module
            .as_mir()
            .visit_definition_ids(
                &mut |id| {
                    let owner = id.module();
                    if owner != &module.as_mir().identity && owners.contains(owner) {
                        dependencies.insert(owner.clone());
                    }
                    Ok(())
                },
                cancel,
            )
            .map_err(|error| SourceProgramError::Lowering {
                module: Box::new(module.as_mir().identity.clone()),
                error: MirLoweringError::from(error),
            })?;
        *module.dependencies_mut() = dependencies.into_iter().collect();
    }
    Ok(())
}
