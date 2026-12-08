//! Cold installation from trusted Compact provider image/map pairs. No source or legacy seed.

use crate::{
    error::RuntimeError,
    native::{
        binding::NativeResult,
        bundled::{
            Binding, CompactProviders,
            core::bindings as core_bindings,
            image::{ImageMap, SelectedBinding, conflict},
        },
        catalog::{
            DeclarationCatalog,
            source::{CheckedSourceModule, check_cancel},
        },
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::compact::{
    artifact::{CompactArtifact, provider},
    program::CompactModule,
};
use kagari_core_image::owns as is_core;
use kagari_exec::{declarations::NativeDeclaration, exec_types::PublicItem};
use std::collections::BTreeMap;

/// Trusted Std adapter inventory and its independently generated pair.
#[doc(hidden)]
pub struct StandardImage<'a> {
    pub pair: (&'a [u8], &'a str),
    pub adapters: Vec<(ModuleIdentity, Vec<Binding>)>,
    pub omit_output: bool,
}

/// Decode and independently verify both pairs before installing any usable registry.
/// Only the trusted provider bytes, not application imports, authorize declarations.
/// The map fingerprint checks correspondence; it does not authenticate publisher identity.
#[doc(hidden)]
pub fn install(
    core_pair: (&[u8], &str),
    standard: Option<StandardImage<'_>>,
    cancel: &CancellationToken,
) -> NativeResult<CompactProviders> {
    let Image {
        artifact: core_image,
        map,
    } = Image::load(core_pair, is_core, cancel)?;
    let foundation = owners(&core_image, is_core);
    CompactProviders::validate_task_storage(core_image.program())?;
    let mut providers = CompactProviders::default();
    let catalog = requirement_catalog(foundation.values().copied(), cancel)?;
    let selected = authorize(&core_image, map, core_bindings(), &catalog, None, cancel)?;
    install_selected(&mut providers, selected, cancel)?;

    if let Some(standard) = standard {
        let Image { artifact, map } = Image::load(standard.pair, is_std, cancel)?;
        verify_foundation(&foundation, &owners(&artifact, is_core), cancel)?;
        let catalog = requirement_catalog(
            foundation
                .values()
                .copied()
                .chain(owners(&artifact, is_std).into_values()),
            cancel,
        )?;
        let output = ModuleIdentity::new("kagari-std", ["io"]).map_err(conflict)?;
        let omitted = standard.omit_output.then_some(&output);
        let selected = authorize(&artifact, map, standard.adapters, &catalog, omitted, cancel)?;
        install_selected(&mut providers, selected, cancel)?;
    }
    check_cancel(cancel)?;
    Ok(providers)
}

struct Image {
    artifact: CompactArtifact,
    map: ImageMap,
}

impl Image {
    fn load(
        (bytes, text): (&[u8], &str),
        select: fn(&ModuleIdentity) -> bool,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        check_cancel(cancel)?;
        let (fingerprint, map) = ImageMap::parse(text)?;
        let artifact = CompactArtifact::from_bytes(bytes, cancel).map_err(|error| {
            check_cancel(cancel).err().unwrap_or_else(|| {
                RuntimeError::module_validation(format!("bundled Compact image: {error}"))
            })
        })?;
        if artifact.source_package().is_some() {
            return Err(conflict(
                "Compact provider image must not carry source text",
            ));
        }
        if artifact.executable_fingerprint() != fingerprint {
            return Err(conflict("binding map was generated for a different image"));
        }
        if !map
            .providers
            .iter()
            .eq(owners(&artifact, select).into_keys())
        {
            return Err(conflict(
                "binding map does not select the exact provider owner cohort",
            ));
        }
        Ok(Self { artifact, map })
    }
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

fn authorize(
    artifact: &CompactArtifact,
    mut map: ImageMap,
    adapters: impl IntoIterator<Item = (ModuleIdentity, Vec<Binding>)>,
    catalog: &DeclarationCatalog,
    omitted: Option<&ModuleIdentity>,
    cancel: &CancellationToken,
) -> NativeResult<Vec<SelectedBinding>> {
    let evidence =
        provider::project(artifact.program(), &map.providers, cancel).map_err(|error| {
            check_cancel(cancel)
                .err()
                .unwrap_or_else(|| conflict(error))
        })?;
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
                return Err(conflict(
                    "bundled Compact image declares unsupported Native storage",
                ));
            }
        }
        for record in owner.native_declarations {
            check_cancel(cancel)?;
            insert_target(&mut targets, record)?;
        }
    }
    if let Some(owner) = omitted {
        map.omit_checked(owner, &mut targets, cancel)?;
    }
    map.authorize(adapters, targets, catalog, cancel)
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
) -> NativeResult<DeclarationCatalog> {
    let mut checked = Vec::new();
    for module in modules {
        let mut traits = Vec::new();
        // Bundled requirements resolve public protocol/member identities, not
        // executable placements or trait references copied from dependencies.
        for item in &module.contract.public_items {
            check_cancel(cancel)?;
            if let PublicItem::Trait(trait_def) = item {
                traits.push(trait_def.semantic());
            }
        }
        checked.push(CheckedSourceModule {
            identity: module.identity.clone(),
            traits,
            types: vec![],
            implementations: vec![],
            native_signatures: vec![],
        });
    }
    DeclarationCatalog::from_checked_source(checked, cancel)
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
    selected: Vec<SelectedBinding>,

    cancel: &CancellationToken,
) -> NativeResult<()> {
    for SelectedBinding {
        target,
        declaration,
        compact,
        ..
    } in selected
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
        let adapter = compact.ok_or_else(|| {
            conflict(format_args!(
                "missing Compact adapter for {}::{target:?}",
                declaration.declaration.module()
            ))
        })?;
        providers.install(declaration, adapter)?;
    }
    Ok(())
}
