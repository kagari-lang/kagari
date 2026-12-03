//! Source-free installation of the bundled, checked standard providers.

use crate::{
    io::OutputBindings,
    namespaces,
    source::{self, Target},
};
use kagari_bytecode::{artifact::KbcArtifact, program::verified::VerifiedBytecodeProgram};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId as DeclarationName, DefinitionSegment},
        map::DefinitionContext,
    },
};
use kagari_runtime::{
    error::{RuntimeError, reason::CancellationReason},
    native::{
        binding::NativeResult,
        catalog::DeclarationCatalog,
        installation::{
            NativeInstallation,
            source::{NativeStorageRegistrations, SourceRegistrations},
        },
        storage::NativeStorage,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
};

const IMAGE: &[u8] = include_bytes!("../image/standard.kbc");
const BINDING_MAP: &str = include_str!("../image/standard.map");

/// Read the embedded Core declarations for authoring independent Native modules.
///
/// The declarations come from the verified standard image, never from an application
/// artifact. No bindings or storage are installed.
pub fn core_catalog(cancel: &CancellationToken) -> NativeResult<DeclarationCatalog> {
    let (program, map) = load_image(cancel)?;
    DeclarationCatalog::default().with_verified_modules(&program, &map.core)
}

/// Read checked Core and standard nominal contracts for authoring custom Native modules.
///
/// Only the embedded provider image contributes declarations. This does not install
/// callbacks, storage or the optional `std::io` provider.
pub fn catalog(cancel: &CancellationToken) -> NativeResult<DeclarationCatalog> {
    let (program, mut map) = load_image(cancel)?;
    map.providers
        .remove(&namespaces::module("std", "io").map_err(conflict)?);
    let (catalog, _) =
        DeclarationCatalog::from_verified_provider_modules(&program, &map.providers, cancel)?;
    catalog.with_verified_modules(&program, &map.core)
}

/// Seal the embedded standard providers and bundled core, without a frontend or application.
///
/// Use [`crate::io::bindings`] to supply a host sink. `None` leaves `std::io`
/// uninstalled. Every installation owns its supplied callbacks; the image contains
/// no captured state. If the image, selectors, or checked metadata disagree with
/// the current Rust adapters, installation fails before publishing any providers.
pub fn installation(
    output: Option<OutputBindings>,
    cancel: &CancellationToken,
) -> NativeResult<NativeInstallation> {
    let (program, mut map) = load_image(cancel)?;
    let output_owner = namespaces::module("std", "io").map_err(conflict)?;
    if output.is_none() {
        map.providers.remove(&output_owner);
        map.bindings.retain(|(owner, _), _| *owner != output_owner);
    }
    let adapters = source::bindings()
        .chain(output.map(|bindings| (output_owner, source::output_bindings(bindings))));
    let (catalog, mut targets) =
        DeclarationCatalog::from_verified_provider_modules(&program, &map.providers, cancel)?;
    let catalog = catalog.with_verified_modules(&program, &map.core)?;
    let mut bindings = Vec::new();
    for (owner, adapters) in adapters {
        if !map.providers.contains(&owner) {
            return Err(conflict(format!("missing provider owner {owner}")));
        }
        for binding in adapters {
            let key = (owner.clone(), binding.target);
            let path = map
                .bindings
                .remove(&key)
                .ok_or_else(|| conflict(format!("unmapped selector {:?} in {}", key.1, key.0)))?;
            let declaration = targets.remove(&path).ok_or_else(|| {
                conflict(format!(
                    "missing or repeated checked Native target {path:?}"
                ))
            })?;
            if binding.host_policy != declaration.records().function.host_policy {
                return Err(conflict(format!("Host policy mismatch for {path:?}")));
            }
            // The verified Native declaration already includes checked callable requirements.
            bindings.push((declaration, binding.pending));
        }
    }
    if !(map.bindings.is_empty() && targets.is_empty()) {
        return Err(conflict("unmatched selectors or checked Native targets"));
    }
    let storage = NativeStorageRegistrations {
        types: vec![
            (catalog.task_type()?, NativeStorage::task()),
            (catalog.task_scope_type()?, NativeStorage::task_scope()),
        ],
    };
    NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        bindings,
        SourceRegistrations {
            storage,
            ..Default::default()
        },
        cancel,
    )
}

fn load_image(cancel: &CancellationToken) -> NativeResult<(VerifiedBytecodeProgram, ImageMap)> {
    let (fingerprint, map) = ImageMap::parse(BINDING_MAP)?;
    Ok((verify_image(fingerprint, cancel)?, map))
}

fn verify_image(
    fingerprint: u64,
    cancel: &CancellationToken,
) -> NativeResult<VerifiedBytecodeProgram> {
    let validate = |error: &dyn Display| match cancel.check() {
        Ok(()) => RuntimeError::module_validation(format!("standard provider image: {error}")),
        Err(_) => CancellationReason::DeclarationCorrespondenceCancelled.into(),
    };
    cancel
        .check()
        .map_err(|_| CancellationReason::DeclarationCorrespondenceCancelled)?;
    let artifact = KbcArtifact::from_bytes(IMAGE).map_err(|error| validate(&error))?;
    if artifact.records().header.content_hash.0 != fingerprint {
        return Err(conflict("binding map was generated for a different image"));
    }
    let context = DefinitionContext::new().map_err(|error| validate(&error))?;
    // `into_verified` checks envelope resource limits before graph verification.
    let artifact = artifact
        .import_into(&context, cancel)
        .map_err(|error| validate(&error))?;
    let verified = artifact
        .into_records()
        .into_verified(&Default::default(), &context, cancel)
        .map_err(|error| validate(&error))?;
    Ok(verified.into_bytecode())
}

#[derive(Default)]
struct ImageMap {
    core: BTreeSet<ModuleIdentity>,
    providers: BTreeSet<ModuleIdentity>,
    bindings: BTreeMap<(ModuleIdentity, Target), DeclarationName>,
}

impl ImageMap {
    fn parse(text: &str) -> NativeResult<(u64, Self)> {
        let mut lines = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.starts_with('#'));
        let fingerprint = lines
            .next()
            .and_then(|(_, line)| line.strip_prefix("image\t"))
            .and_then(|hash| u64::from_str_radix(hash, 16).ok())
            .ok_or_else(|| conflict("missing binding map image fingerprint"))?;
        let mut map = Self::default();
        for (index, line) in lines {
            let invalid = || {
                conflict(format!(
                    "invalid or repeated map entry at line {}",
                    index + 1
                ))
            };
            let fields = line.split('\t').collect::<Vec<_>>();
            let [kind, package, module, rest @ ..] = fields.as_slice() else {
                return Err(invalid());
            };
            let owner = ModuleIdentity::new(*package, module.split("::"))
                .map_err(|error| conflict(format!("map entry at line {}: {error}", index + 1)))?;
            owner.validate_source().map_err(|_| invalid())?;
            let inserted = match (*kind, rest) {
                ("core", []) => !map.providers.contains(&owner) && map.core.insert(owner),
                ("provider", []) => !map.core.contains(&owner) && map.providers.insert(owner),
                ("fn", [name, occurrence]) if map.providers.contains(&owner) => {
                    let target = Target::Function((*name).into());
                    let function =
                        segment(DefinitionKind::Function, name, occurrence).ok_or_else(invalid)?;
                    map.bind(owner, target, [function])
                }
                ("method", [header, method, occurrence, member])
                    if map.providers.contains(&owner) =>
                {
                    let target = Target::Method {
                        header: (*header).into(),
                        method: (*method).into(),
                    };
                    let implementation =
                        segment(DefinitionKind::Impl, "", occurrence).ok_or_else(invalid)?;
                    let method =
                        segment(DefinitionKind::Method, method, member).ok_or_else(invalid)?;
                    map.bind(owner, target, [implementation, method])
                }
                _ => false,
            };
            if !inserted {
                return Err(invalid());
            }
        }
        Ok((fingerprint, map))
    }

    fn bind<'a>(
        &mut self,
        owner: ModuleIdentity,
        target: Target,
        segments: impl IntoIterator<Item = DefinitionSegment<'a>>,
    ) -> bool {
        let Ok(declaration) = DeclarationName::from_segments(owner.clone(), segments) else {
            return false;
        };
        self.bindings.insert((owner, target), declaration).is_none()
    }
}

fn segment<'a>(
    kind: DefinitionKind,
    name: &'a str,
    occurrence: &str,
) -> Option<DefinitionSegment<'a>> {
    Some(DefinitionSegment {
        kind,
        name,
        occurrence: occurrence.parse().ok()?,
    })
}

fn conflict(message: impl Display) -> RuntimeError {
    RuntimeError::metadata_conflict(format!("standard provider image: {message}"))
}
