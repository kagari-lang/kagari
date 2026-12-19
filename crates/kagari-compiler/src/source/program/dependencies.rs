//! Retain module edges introduced by specialization before the graph is sealed.
use super::SourceProgramError;
use crate::source::lower::MirLoweringError;
use kagari_base::{cancellation::CancellationToken, identity::references::DefinitionReferences};
use kagari_mir::function::MirModule;
use std::collections::{BTreeSet, HashSet};

pub(super) fn attach(
    modules: &mut [MirModule],
    cancel: &CancellationToken,
) -> Result<(), SourceProgramError> {
    let owners: HashSet<_> = modules
        .iter()
        .map(|module| module.identity.clone())
        .collect();
    for module in modules {
        let mut dependencies: BTreeSet<_> = module.dependencies.iter().cloned().collect();
        module
            .visit_definition_ids(
                &mut |id| {
                    let owner = id.module();
                    if owner != &module.identity && owners.contains(owner) {
                        dependencies.insert(owner.clone());
                    }
                    Ok(())
                },
                cancel,
            )
            .map_err(|error| SourceProgramError::Lowering {
                module: Box::new(module.identity.clone()),
                error: MirLoweringError::from(error),
            })?;
        module.dependencies = dependencies.into_iter().collect();
    }
    Ok(())
}
