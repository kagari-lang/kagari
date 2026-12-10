//! Cold installation from trusted Compact provider image/map pairs. No source or legacy seed.

use crate::native::bundled::{
    Binding, CompactProviders, NativeResult, RequirementCatalog, StorageBinding, core_bindings,
    core_storage,
    image::{ImageMap, SelectedBinding, check_cancel, conflict},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::{CompactArtifact, provider},
    program::CompactModule,
};
use kagari_core_image::owns as is_core;
use kagari_exec::{
    declarations::{NativeDeclaration, TypeDeclaration},
    exec_types::PublicItem,
};
use std::collections::BTreeMap;

/// Trusted Std adapter inventory and its independently generated pair.
#[doc(hidden)]
pub struct StandardImage<'a> {
    pub pair: (&'a CompactArtifact, &'a str),
    pub adapters: Vec<(ModuleIdentity, Vec<Binding>)>,
    pub storage: Vec<StorageBinding>,
    pub omit_output: bool,
}

/// Validate both pairs and authorize their adapters before returning a registry.
/// Only independently verified provider images, not application imports, authorize declarations.
/// The map fingerprint checks correspondence; it does not authenticate publisher identity.
#[doc(hidden)]
pub fn install(
    (core_image, text): (&CompactArtifact, &str),
    standard: Option<StandardImage<'_>>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    check_cancel(cancel)?;

    let foundation = owners(core_image, is_core);
    let map = checked_map(core_image, text, &foundation)?;
    CompactProviders::validate_task_storage(core_image.program())?;
    let mut providers = CompactProviders::default();
    let catalog = requirement_catalog(foundation.values().copied(), cancel)?;
    let selected = authorize(
        core_image,
        map,
        core_bindings(),
        core_storage().collect(),
        &catalog,
        None,
        cancel,
    )?;
    install_selected(&mut providers, selected, cancel)?;

    if let Some(standard) = standard {
        check_cancel(cancel)?;
        let (artifact, text) = standard.pair;
        let standard_owners = owners(artifact, is_std);
        let map = checked_map(artifact, text, &standard_owners)?;
        verify_foundation(&foundation, &owners(artifact, is_core), cancel)?;
        let catalog = requirement_catalog(
            foundation
                .values()
                .copied()
                .chain(standard_owners.into_values()),
            cancel,
        )?;
        let output = ModuleIdentity::new("kagari-std", ["io"]).map_err(conflict)?;
        let omitted = standard.omit_output.then_some(&output);
        let selected = authorize(
            artifact,
            map,
            standard.adapters,
            standard.storage,
            &catalog,
            omitted,
            cancel,
        )?;
        install_selected(&mut providers, selected, cancel)?;
    }
    check_cancel(cancel)?;
    Ok(providers)
}

fn checked_map(
    artifact: &CompactArtifact,
    text: &str,
    owners: &BTreeMap<&ModuleIdentity, &CompactModule>,
) -> NativeResult<ImageMap> {
    let (fingerprint, map) = ImageMap::parse(text)?;
    if artifact.source_package().is_some() {
        return Err(conflict(
            "Compact provider image must not carry source text",
        ));
    }
    if artifact.executable_fingerprint() != fingerprint {
        return Err(conflict("binding map was generated for a different image"));
    }
    if !map.providers.iter().eq(owners.keys().copied()) {
        return Err(conflict(
            "binding map does not select the exact provider owner cohort",
        ));
    }
    Ok(map)
}

fn owners(
    artifact: &CompactArtifact,
    select: fn(&ModuleIdentity) -> bool,
) -> BTreeMap<&ModuleIdentity, &CompactModule> {
    artifact
        .program()
        .program()
        .modules
        .iter()
        .filter(|module| select(&module.identity))
        .map(|module| (&module.identity, module))
        .collect()
}

struct SelectedImage {
    callables: Vec<SelectedBinding>,
    storage: Vec<(TypeDeclaration, StorageBinding)>,
}

fn authorize(
    artifact: &CompactArtifact,
    mut map: ImageMap,
    adapters: impl IntoIterator<Item = (ModuleIdentity, Vec<Binding>)>,
    storage: Vec<StorageBinding>,
    catalog: &RequirementCatalog,
    omitted: Option<&ModuleIdentity>,
    cancel: &CancellationToken,
) -> NativeResult<SelectedImage> {
    let evidence =
        provider::project(artifact.program(), &map.providers, cancel).map_err(|error| {
            check_cancel(cancel)
                .err()
                .unwrap_or_else(|| conflict(error))
        })?;
    let mut storage_bindings = BTreeMap::new();
    for binding in storage {
        check_cancel(cancel)?;
        let id = binding.declaration();
        if !map.providers.contains(id.module()) || omitted == Some(id.module()) {
            return Err(conflict(format_args!(
                "unselected Native storage owner for {id:?}"
            )));
        }
        if storage_bindings.insert(id.clone(), binding).is_some() {
            return Err(conflict("repeated Native storage binding"));
        }
    }
    let mut selected_storage = Vec::new();
    let mut targets = BTreeMap::new();
    for owner in evidence {
        check_cancel(cancel)?;
        if !owner.host_schemas.is_empty() || !owner.host_fields.is_empty() {
            return Err(conflict(
                "bundled Compact image declares unsupported Host schemas or fields",
            ));
        }
        for storage in owner.native_storage {
            check_cancel(cancel)?;
            let task = storage.declaration.module().package().as_str() == "kagari-core"
                && storage.declaration.module().segments().eq(["task"])
                && matches!(storage.declaration.name(), Some("Task" | "TaskScope"));
            if !task {
                let id = &storage.declaration;
                let binding = storage_bindings.remove(id).ok_or_else(|| {
                    conflict(format_args!("missing Native storage binding for {id:?}"))
                })?;
                selected_storage.push((storage, binding));
            }
        }
        for record in owner.native_declarations {
            check_cancel(cancel)?;
            insert_target(&mut targets, record)?;
        }
    }
    if let Some(id) = storage_bindings.keys().next() {
        return Err(conflict(format_args!(
            "missing checked Native storage {id:?}"
        )));
    }
    if let Some(owner) = omitted {
        map.omit_checked(owner, &mut targets, cancel)?;
    }
    let callables = map.authorize(adapters, targets, catalog, cancel)?;
    Ok(SelectedImage {
        callables,
        storage: selected_storage,
    })
}

fn is_std(owner: &ModuleIdentity) -> bool {
    owner.package().as_str() == "kagari-std"
}

fn verify_foundation(
    foundation: &BTreeMap<&ModuleIdentity, &CompactModule>,
    dependencies: &BTreeMap<&ModuleIdentity, &CompactModule>,
    cancel: &CancellationToken,
) -> NativeResult<()> {
    if !foundation.keys().eq(dependencies.keys()) {
        return Err(conflict("Compact Std has a different Core owner cohort"));
    }
    for (owner, core) in foundation {
        check_cancel(cancel)?;
        if core.contract != dependencies[owner].contract {
            return Err(conflict(format_args!(
                "Compact Std has a different Core contract for {owner}"
            )));
        }
    }
    Ok(())
}

fn requirement_catalog<'a>(
    modules: impl IntoIterator<Item = &'a CompactModule>,
    cancel: &CancellationToken,
) -> NativeResult<RequirementCatalog> {
    let mut checked = Vec::new();
    for module in modules {
        for item in &module.contract.public_items {
            check_cancel(cancel)?;
            if let PublicItem::Trait(trait_def) = item {
                let declaration = DefinitionId::root(module.identity.clone())
                    .and_then(|root| root.child(DefinitionKind::Trait, &trait_def.name, 0))
                    .map_err(conflict)?;
                checked.push((declaration, trait_def.semantic()));
            }
        }
    }
    RequirementCatalog::new(checked, cancel)
}

fn insert_target(
    targets: &mut BTreeMap<DefinitionId, NativeDeclaration>,
    record: NativeDeclaration,
) -> NativeResult<()> {
    if targets.insert(record.declaration.clone(), record).is_some() {
        return Err(conflict("repeated Compact provider declaration"));
    }
    Ok(())
}

fn install_selected(
    providers: &mut CompactProviders,
    selected: SelectedImage,
    cancel: &CancellationToken,
) -> NativeResult<()> {
    for (declaration, binding) in selected.storage {
        check_cancel(cancel)?;
        providers.install_storage(&declaration, binding)?;
    }
    for SelectedBinding {
        declaration,
        compact,
    } in selected.callables
    {
        check_cancel(cancel)?;
        if declaration.function.method_policy.receiver_access.is_some()
            || declaration.concrete_result.is_some()
        {
            return Err(conflict(format_args!(
                "unsupported Compact binding policy for {:?}",
                declaration.declaration
            )));
        }
        providers.install(declaration, compact)?;
    }
    Ok(())
}
