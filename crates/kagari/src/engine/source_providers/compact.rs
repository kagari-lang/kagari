//! Cold source-provider bootstrap for trusted staged Compact library images.

use super::{InstalledBundle, ProviderCapture, SourceProviders};
#[cfg(feature = "stdlib")]
use crate::engine::bundled_image::compact::{standard_owners, standard_sources};
use crate::{
    CompileResult,
    engine::bundled_image::compact::{core_owners, core_sources},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::artifact::{CompactArtifact, provider};
use kagari_core_image as core_image;
use kagari_exec::{declarations::executable::ExecutableModule, source::checked_text_fingerprint};
use kagari_source::{package::PackageEnvironment, source_database::SourceSnapshot};
#[cfg(feature = "stdlib")]
use kagari_stdlib::portable;
use std::{collections::BTreeSet, fmt::Display, sync::Arc};

impl SourceProviders {
    pub(in crate::engine) fn load_core(cancel: &CancellationToken) -> CompileResult<Arc<Self>> {
        let (source, evidence) = project_core(embedded_core(cancel)?, cancel)?;
        let bundle = InstalledBundle {
            owners: source.package_ids(),
            aliases: Default::default(),
            prelude: None,
        };
        Self::finish_compact_capture(source, evidence, bundle, cancel)
    }

    /// Stage the full Core/Std source profile without installing any runtime providers.
    #[cfg(feature = "stdlib")]
    pub(in crate::engine) fn load_standard(cancel: &CancellationToken) -> CompileResult<Arc<Self>> {
        let core = embedded_core(cancel)?;
        let standard = portable::verified(cancel).map_err(|error| staging_error(error, cancel))?;
        Self::capture_standard(core, standard, cancel)
    }

    #[cfg(feature = "stdlib")]
    fn capture_standard(
        core: &CompactArtifact,
        standard: &CompactArtifact,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        check_owners(standard, core_owners().chain(standard_owners()), cancel)?;
        let (foundation, mut evidence) = project_core(core, cancel)?;
        check_shared_foundation(core, standard, cancel)?;
        let source = standard_sources(&foundation, cancel)?;
        evidence.extend(project(standard, standard_owners(), &source, cancel)?);
        let bundle = InstalledBundle::with_standard_defaults(source.package_ids())?;
        Self::finish_compact_capture(source, evidence, bundle, cancel)
    }

    fn finish_compact_capture(
        source: SourceSnapshot,
        mut evidence: Vec<ExecutableModule>,
        bundled: InstalledBundle,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        evidence.sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
        let roots = bundled.owners.clone();
        // Pin provider scopes *before* SDK capture applies import defaults. A caller's
        // explicit scope must not redirect imports inside a bundled provider.
        let packages = PackageEnvironment::from_projection(
            roots
                .iter()
                .cloned()
                .map(|owner| (owner, Default::default()))
                .collect(),
        )
        .map_err(|error| staging_error(error, cancel))?;
        let capture = ProviderCapture {
            source: source.with_packages(packages),
            roots,
            standalone: false,
            bundled,
        };
        Self::new(capture, evidence.into(), cancel).map(Arc::new)
    }
}

fn embedded_core(cancel: &CancellationToken) -> CompileResult<&'static CompactArtifact> {
    core_image::verified(cancel).map_err(|error| staging_error(error, cancel))
}

fn project_core(
    artifact: &CompactArtifact,
    cancel: &CancellationToken,
) -> CompileResult<(SourceSnapshot, Vec<ExecutableModule>)> {
    check_owners(artifact, core_owners(), cancel)?;
    let source = core_sources(cancel)?;
    let evidence = project(artifact, core_owners(), &source, cancel)?;
    Ok((source, evidence))
}

fn check_owners<'a>(
    artifact: &CompactArtifact,
    owners: impl Iterator<Item = &'a ModuleIdentity>,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
    if artifact.source_package().is_some() {
        return Err(staging_error(
            "expected a source-free library image",
            cancel,
        ));
    }
    let program = artifact.program().program();
    let root = &program.modules[program.root.index()].identity;
    let mut expected = owners.collect::<BTreeSet<_>>();
    if !expected.insert(root) {
        return Err(staging_error(
            "library image root is a provider owner",
            cancel,
        ));
    }
    for module in &program.modules {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if !expected.remove(&module.identity) {
            return Err(staging_error(
                format_args!("unexpected library image owner {}", module.identity),
                cancel,
            ));
        }
    }
    if let Some(owner) = expected.first() {
        return Err(staging_error(
            format_args!("missing library image owner {owner}"),
            cancel,
        ));
    }
    Ok(())
}

fn project<'a>(
    artifact: &CompactArtifact,
    owners: impl Iterator<Item = &'a ModuleIdentity>,
    source: &SourceSnapshot,
    cancel: &CancellationToken,
) -> CompileResult<Vec<ExecutableModule>> {
    let owners: Vec<_> = owners.collect();
    let evidence = provider::project(artifact.program(), owners.iter().copied(), cancel)
        .map_err(|error| staging_error(error, cancel))?;
    let manifest = artifact
        .program()
        .program()
        .source_manifest
        .as_ref()
        .ok_or_else(|| staging_error("missing library source anchors", cancel))?;
    for owner in owners {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let document = source
            .module(owner)
            .ok_or_else(|| staging_error(format_args!("missing source for {owner}"), cancel))?;
        let mut anchors = manifest
            .documents
            .iter()
            .filter(|anchor| anchor.modules.contains(owner));
        let Some(anchor) = anchors.next() else {
            // A re-export-only module can have no authored declaration to anchor.
            if evidence.iter().any(|record| &record.identity == owner) {
                return Err(staging_error(
                    format_args!("missing source anchor for {owner}"),
                    cancel,
                ));
            }
            continue;
        };
        let fingerprint = checked_text_fingerprint(document.text(), cancel)
            .map_err(|error| staging_error(error, cancel))?;
        if anchors.next().is_some()
            || anchor.uri != document.name()
            || anchor.byte_length != document.text().len() as u64
            || anchor.fingerprint != fingerprint
        {
            return Err(staging_error(
                format_args!("source anchor mismatch for {owner}"),
                cancel,
            ));
        }
    }
    Ok(evidence)
}

#[cfg(feature = "stdlib")]
fn check_shared_foundation(
    core: &CompactArtifact,
    standard: &CompactArtifact,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    let core = &core.program().program().modules;
    let standard = &standard.program().program().modules;
    for owner in core_owners() {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let core = core.iter().find(|module| &module.identity == owner);
        let standard = standard.iter().find(|module| &module.identity == owner);
        if !core
            .zip(standard)
            .is_some_and(|(core, standard)| core.contract == standard.contract)
        {
            return Err(staging_error(
                format_args!("Std carries a different Core contract for {owner}"),
                cancel,
            ));
        }
    }
    Ok(())
}

fn staging_error(error: impl Display, cancel: &CancellationToken) -> EmbeddingError {
    if cancel.check().is_err() {
        EmbeddingError::Cancelled
    } else {
        EmbeddingError::Source {
            message: format!("bundled source providers: {error}"),
        }
    }
}

#[cfg(all(test, feature = "stdlib"))]
mod tests {
    use super::project;
    use crate::{
        engine::{
            bundled_image::generate_compact,
            source::{ArtifactOptions, SourceSession, export},
            source_bindings::BindingError,
            source_providers::SourceProviders,
        },
        error::EmbeddingError,
    };
    use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
    use kagari_bytecode::artifact::CompactArtifact;
    use kagari_core_source::packaged_modules;
    use kagari_source::source::SourceFile;
    use kagari_stdlib::{io, portable::compact_installation};
    use kagari_types::{language::binding::future_declaration, ty::TyKind};
    use std::sync::{Arc, Mutex};

    const URI: &str = "memory://compact-sdk-task.kgr";
    const SOURCE: &str = include_str!("../../../tests/fixtures/compact-sdk-task.kgr");

    #[test]
    fn staged_sdk_source_spawns_an_evaluated_future_from_stripped_artifact() {
        let cancel = CancellationToken::default();
        let images = generate_compact(false, &cancel).unwrap();
        let [core, standard] = images.as_slice() else {
            panic!("expected Core and Std candidates");
        };
        let task_owner = ModuleIdentity::new("kagari-core", ["task"]).unwrap();
        let bytes = {
            let core = CompactArtifact::from_bytes(&core.bytes, &cancel).unwrap();
            let standard = CompactArtifact::from_bytes(&standard.bytes, &cancel).unwrap();
            assert!(matches!(
                SourceProviders::capture_standard(&core, &core, &cancel),
                Err(EmbeddingError::Source { message }) if message.contains("missing library image owner")
            ));
            let providers = SourceProviders::capture_standard(&core, &standard, &cancel).unwrap();
            let checked = {
                let engine = SourceSession::new(None, providers).unwrap();
                let checked = engine.compile_source(SourceFile::new(URI, SOURCE)).unwrap();
                let task_source = packaged_modules()
                    .iter()
                    .find(|file| file.module_identity() == &task_owner)
                    .unwrap();
                let impostor = SourceFile::new_in_module(
                    "memory://substituted-task.kgr",
                    task_source.text(),
                    task_owner.clone(),
                )
                .unwrap();
                let snapshot = engine.source_snapshot();
                let root = snapshot.module(checked.module_identity()).unwrap().id();
                let substituted = snapshot
                    .include_files([Arc::new(impostor)], &cancel)
                    .unwrap();
                assert!(matches!(
                    project(&core, [&task_owner].into_iter(), &substituted, &cancel),
                    Err(EmbeddingError::Source { message }) if message.contains("source anchor mismatch")
                ));
                assert!(matches!(
                    engine.compile_snapshot(substituted, root, &cancel),
                    Err(EmbeddingError::ProviderBinding(error))
                        if matches!(*error, BindingError::CaptureMismatch(ref owner) if owner == &task_owner)
                ));
                checked
            };
            let checked = checked.inputs().recheck(&cancel).unwrap();
            let encoded = export(
                &checked,
                ArtifactOptions {
                    retain_source: true,
                    ..Default::default()
                },
            )
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
            let artifact = CompactArtifact::from_bytes(&encoded, &cancel).unwrap();
            let package = artifact.source_package().unwrap();
            assert_eq!(
                package
                    .documents
                    .iter()
                    .find(|document| document.uri == URI)
                    .unwrap()
                    .text,
                SOURCE
            );
            artifact.without_source_package().to_bytes(&cancel).unwrap()
        };
        let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(source.is_none());
        let root = &program.program().modules[program.program().root.index()];
        let spawn = root
            .native_imports
            .iter()
            .find(|import| {
                let id = &import.instance.declaration;
                id.module() == &task_owner && id.name() == Some("spawn")
            })
            .expect("authored Core spawn import");
        assert!(
            matches!(spawn.signature.params[1].kind(), TyKind::NativeObject(future)
            if future.declaration == future_declaration())
        );
        let io_owner = ModuleIdentity::new("kagari-std", ["io"]).unwrap();
        assert!(root.native_imports.iter().any(|import| {
            let id = &import.instance.declaration;
            id.module() == &io_owner && id.name() == Some("println")
        }));

        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&written);
        let output = io::bindings(move |text, suffix| {
            sink.lock().unwrap().push(format!("{text}{suffix}"));
            Ok(())
        });
        let providers = compact_installation(
            (&core.bytes, &core.map),
            (&standard.bytes, &standard.map),
            Some(output),
            &cancel,
        )
        .unwrap();
        assert_eq!(
            providers
                .run_task_scope_i32(program, "run", &cancel)
                .unwrap(),
            42
        );
        assert_eq!(*written.lock().unwrap(), ["spawned\n"]);
    }
}
