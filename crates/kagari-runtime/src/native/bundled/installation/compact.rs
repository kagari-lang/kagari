//! Cold installation from trusted Compact provider image/map pairs. No source or legacy seed.

use crate::{
    native::{
        bundled::{
            CompactProviders, NativeModule, NativeResult, StorageBinding, core_modules,
            image::{ImageMap, SelectedBinding, check_cancel, conflict},
        },
        task::valid_task_storage,
    },
    task::scope::TASK_MODULE,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, program::CompactModule};
use kagari_core_image::{PAIR, official, owns as is_core};
use kagari_exec::declarations::{NativeDeclaration, TypeDeclaration, executable::bundled};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Trusted Std adapter inventory and its independently generated pair.
#[doc(hidden)]
pub struct StandardImage<'a> {
    pub pair: (&'a CompactArtifact, &'a str),
    pub modules: Vec<(ModuleIdentity, NativeModule)>,
    pub owners: BTreeSet<ModuleIdentity>,
    pub dependencies: BTreeSet<ModuleIdentity>,
}

/// Validate the foundation and each provider group in dependency order.
/// Only independently verified provider images, not application imports, authorize declarations.
/// The map fingerprint checks correspondence; it does not authenticate publisher identity.
#[doc(hidden)]
pub fn install<'a>(
    (core_image, text): (&CompactArtifact, &str),
    standard: impl IntoIterator<Item = StandardImage<'a>>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    check_cancel(cancel)?;

    let foundation = owners(core_image, is_core);
    let map = checked_map(core_image, text, &foundation, cancel)?;
    if !foundation
        .get(&*TASK_MODULE)
        .is_some_and(|module| valid_task_storage(&module.layouts))
    {
        return Err(conflict(
            "bundled Compact Core has invalid Task storage or SpawnError",
        ));
    }
    let mut providers = CompactProviders::default();
    let selected = authorize(core_image, text, map, core_modules(), cancel)?;
    install_selected(&mut providers, selected, cancel)?;

    let mut installed: BTreeMap<&ModuleIdentity, &CompactModule> = BTreeMap::new();
    for group in standard {
        check_cancel(cancel)?;
        let (artifact, text) = group.pair;
        verify_foundation(&foundation, &owners(artifact, is_core), cancel)?;
        let mut selected = BTreeMap::new();
        let mut dependencies = group.dependencies;
        let standard = owners(artifact, is_std);
        for (&id, &module) in &standard {
            check_cancel(cancel)?;
            if group.owners.contains(id) {
                if installed.contains_key(id) {
                    return Err(conflict(format_args!("duplicate Std provider {id}")));
                }
                selected.insert(id, module);
            } else if !dependencies.remove(id)
                || !installed
                    .get(id)
                    .is_some_and(|prior| dependency_matches(prior, module))
            {
                return Err(conflict(format_args!("unmatched Std dependency {id}")));
            }
        }
        if !dependencies.is_empty() || !selected.keys().copied().eq(&group.owners) {
            return Err(conflict("Compact Std group owner cohort mismatch"));
        }
        let map = checked_map(artifact, text, &selected, cancel)?;
        let adapters = authorize(artifact, text, map, group.modules, cancel)?;
        install_selected(&mut providers, adapters, cancel)?;
        installed.extend(selected);
    }
    for &owner in foundation.keys().chain(installed.keys()) {
        check_cancel(cancel)?;
        providers.0.library_modules.insert(owner.clone());
    }
    providers.0.official_core = official(core_image)
        .filter(|_| text == PAIR.1)
        .map(CompactArtifact::program);
    check_cancel(cancel)?;
    Ok(providers)
}

fn identity(artifact: &CompactArtifact, cancel: &CancellationToken) -> NativeResult<u64> {
    let result = artifact.executable_fingerprint(cancel);
    check_cancel(cancel)?;
    result.map_err(conflict)
}

fn checked_map(
    artifact: &CompactArtifact,
    text: &str,
    owners: &BTreeMap<&ModuleIdentity, &CompactModule>,
    cancel: &CancellationToken,
) -> NativeResult<ImageMap> {
    let (fingerprint, map) = ImageMap::parse(text)?;
    if artifact.source_package().is_some() {
        return Err(conflict(
            "Compact provider image must not carry source text",
        ));
    }
    if identity(artifact, cancel)? != fingerprint {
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
    text: &str,
    map: ImageMap,
    modules: impl IntoIterator<Item = (ModuleIdentity, NativeModule)>,
    cancel: &CancellationToken,
) -> NativeResult<SelectedImage> {
    let evidence = bundled::read(text, identity(artifact, cancel)?, &map.providers, cancel)
        .map_err(|error| {
            check_cancel(cancel)
                .err()
                .unwrap_or_else(|| conflict(error))
        })?;
    let mut storage_bindings = BTreeMap::new();
    let mut adapters = Vec::new();
    for (owner, module) in modules {
        check_cancel(cancel)?;
        for binding in module.storage {
            check_cancel(cancel)?;
            let id = binding.declaration();
            if id.module() != &owner || !map.providers.contains(&owner) {
                return Err(conflict(format_args!(
                    "unselected Native storage owner for {id:?}"
                )));
            }
            if storage_bindings.insert(id.clone(), binding).is_some() {
                return Err(conflict("repeated Native storage binding"));
            }
        }
        adapters.push((owner, module.bindings));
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
    let callables = map.authorize(adapters, targets, cancel)?;
    Ok(SelectedImage {
        callables,
        storage: selected_storage,
    })
}

fn is_std(owner: &ModuleIdentity) -> bool {
    owner.package().as_str() == "kagari-std"
}

/// Check a dependency from a verified product against its canonical provider.
/// Independent clients may materialize disjoint generic applications. The
/// same closed key must always describe the same physical contract.
#[doc(hidden)]
pub fn dependency_matches(owner: &CompactModule, dependency: &CompactModule) -> bool {
    if owner.identity != dependency.identity {
        return false;
    }
    let layouts: HashMap<_, _> = owner.layouts.iter().map(|x| (x.ty(), x)).collect();
    let views: HashMap<_, _> = owner.interfaces.iter().map(|x| (&x.interface, x)).collect();
    dependency
        .layouts
        .iter()
        .all(|x| layouts.get(&x.ty()).is_none_or(|&old| old == x))
        && dependency
            .interfaces
            .iter()
            .all(|x| views.get(&x.interface).is_none_or(|&old| old == x))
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
        if !dependency_matches(core, dependencies[owner]) {
            return Err(conflict(format_args!(
                "Compact Std has a different Core contract for {owner}"
            )));
        }
    }
    Ok(())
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
