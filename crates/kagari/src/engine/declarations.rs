//! Prepare the engine's structured registration baseline for source analysis.
use crate::{engine::builder::KagariEngineBuilder, error::EmbeddingError};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, metadata::DefinitionMetadata},
};
use kagari_hir::{
    analysis::{AnalysisDatabase, core_source::packaged_modules},
    imports::environment::ImportEnvironment,
};
use kagari_source::source_database::SourceSnapshot;
use kagari_types::declaration::module::ModuleDecl;
use std::{collections::BTreeSet, sync::Arc};

pub(super) fn prepare(
    builder: &KagariEngineBuilder,
    source_root: &str,
) -> Result<AnalysisDatabase, EmbeddingError> {
    let providers = builder
        .modules
        .iter()
        .map(|module| Arc::new(module.to_declaration()))
        .collect::<Vec<_>>();
    let mut analysis = AnalysisDatabase::new(source_root)?;
    let owners = construction_owners(&providers, &builder.imports);
    let mut imports = builder.imports.clone();
    imports.modules.retain(|owner, _| owners.contains(owner));
    let deferred_scopes = imports.modules.len() != builder.imports.modules.len();
    let closed: Vec<_> = providers
        .iter()
        .filter(|p| owners.contains(&p.records().identity))
        .cloned()
        .collect();
    let deferred_providers = closed.len() != providers.len();
    analysis.set_import_environment(imports);
    analysis.set_native_modules(closed);
    let snapshot = analysis
        .snapshot(SourceSnapshot::default(), &CancellationToken::default())
        .map_err(|error| EmbeddingError::Source {
            message: format!("{error:?}"),
        })?;
    for file in snapshot.declaration_snapshot().files() {
        let checked = snapshot
            .file(file.source().id())
            .expect("checked native bodies");
        if !checked.result().diagnostics().is_empty() {
            return Err(EmbeddingError::Source {
                message: format!(
                    "invalid registered declarations in {}: {:?}",
                    file.source().name(),
                    checked.result().diagnostics()
                ),
            });
        }
    }
    // Project analysis must validate the complete sealed inputs, not replay the
    // construction-only subset.
    if deferred_providers {
        analysis.set_native_modules(providers);
    }
    if deferred_scopes {
        analysis.set_import_environment(builder.imports.clone());
    }
    Ok(analysis)
}

/// Only core and closed registrations can be checked before project acquisition.
/// Removing a provider can remove the last owner of an aliased package, not just
/// the target of a module edge. Defer the entire importer, never prune its scope.
fn construction_owners<'a>(
    providers: &'a [Arc<DefinitionMetadata<ModuleDecl>>],
    imports: &ImportEnvironment,
) -> BTreeSet<&'a ModuleIdentity> {
    let mut closed: Vec<_> = providers.iter().map(|p| p.records()).collect();
    loop {
        let owners: BTreeSet<_> = packaged_modules()
            .iter()
            .map(|core| core.module_identity())
            .chain(closed.iter().map(|module| &module.identity))
            .collect();
        let packages: BTreeSet<_> = owners.iter().map(|owner| &owner.package).collect();
        let previous = closed.len();
        closed.retain(|module| {
            let explicit = imports.modules.get(&module.identity);
            module
                .dependencies
                .iter()
                .chain(
                    explicit
                        .into_iter()
                        .flat_map(|scope| scope.dependencies.iter().chain(&scope.preludes)),
                )
                .all(|owner| owners.contains(owner))
                && explicit.is_none_or(|scope| {
                    scope
                        .packages
                        .dependency_aliases
                        .values()
                        .all(|target| packages.contains(target))
                })
        });
        if previous == closed.len() {
            return owners;
        }
    }
}
