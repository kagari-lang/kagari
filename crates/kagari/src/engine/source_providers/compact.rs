//! Cold source-provider bootstrap for trusted staged Compact library images.

use super::{InstalledBundle, ProviderCapture, SourceProviders};
#[cfg(feature = "std-modules")]
use crate::engine::bundled_image::compact::standard_sources;
use crate::{
    CompileResult,
    engine::bundled_image::compact::{core_owners, core_sources},
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, observe};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_core_image::{self as core_image, SourceImage};
use kagari_exec::{
    declarations::executable::{ExecutableModule, bundled},
    source::checked_text_fingerprint,
};
#[cfg(feature = "std-modules")]
use kagari_runtime::native::bundled::installation::compact::dependency_matches;
use kagari_source::{package::PackageEnvironment, source_database::SourceSnapshot};
#[cfg(feature = "std-modules")]
use kagari_stdlib::{
    documents, portable,
    selection::{Selection, StdModule},
};
use std::{collections::BTreeSet, fmt::Display, sync::Arc};

impl SourceProviders {
    pub(in crate::engine) fn load_core(cancel: &CancellationToken) -> CompileResult<Arc<Self>> {
        let _stage = observe::span("provider.core");
        let (source, evidence) = project_core(embedded_core(cancel)?, core_image::PAIR.1, cancel)?;
        let bundle = InstalledBundle {
            owners: source.package_ids(),
            #[cfg(feature = "std-modules")]
            selection: Selection::default(),
            generated: Default::default(),
            explicit: Default::default(),
            scoped: Default::default(),
            contracts: Default::default(),
            platform: None,
            aliases: Default::default(),
            prelude: None,
        };
        Self::finish_compact_capture(source, evidence, bundle, cancel)
    }

    #[cfg(feature = "stdlib")]
    pub(in crate::engine) fn load_standard(cancel: &CancellationToken) -> CompileResult<Arc<Self>> {
        Self::load_selected(Selection::standard(), cancel)
    }

    #[cfg(feature = "std-modules")]
    pub(in crate::engine) fn load_selected(
        selection: Selection,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        let _stage = observe::span("provider.setup");
        if selection.is_empty() {
            return Self::load_core(cancel);
        }
        Self::capture_standard(
            (embedded_core(cancel)?, core_image::PAIR.1),
            selection,
            |group| {
                Ok((
                    portable::source_image(group, cancel)
                        .map_err(|error| staging_error(error, cancel))?,
                    portable::pair(group).1,
                ))
            },
            cancel,
        )
    }

    #[cfg(feature = "std-modules")]
    fn capture_standard<'a>(
        (core, map): (SourceImage<'_>, &str),
        selection: Selection,
        lookup: impl Fn(StdModule) -> CompileResult<(SourceImage<'a>, &'a str)>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        let (foundation, mut evidence) = project_core(core, map, cancel)?;
        let source = standard_sources(&foundation, selection, cancel)?;
        for group in selection.iter() {
            let (standard, map) = lookup(group)?;
            let members = group.selection();
            let expected = core_owners().chain(members.iter().flat_map(documents::owners));
            check_owners(standard.artifact, expected, cancel)?;
            check_shared_contracts(core.artifact, standard.artifact, core_owners(), cancel)?;
            for dependency in members.iter().filter(|&other| other != group) {
                check_shared_contracts(
                    lookup(dependency)?.0.artifact,
                    standard.artifact,
                    documents::owners(dependency),
                    cancel,
                )?;
            }
            evidence.extend(project(
                standard,
                map,
                documents::owners(group),
                &source,
                cancel,
            )?);
        }
        let bundle = InstalledBundle::with_standard_defaults(source.package_ids(), selection)?;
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
        Self::new(capture, evidence.into(), Arc::default(), cancel).map(Arc::new)
    }
}

fn embedded_core(cancel: &CancellationToken) -> CompileResult<SourceImage<'static>> {
    core_image::source(cancel).map_err(|error| staging_error(error, cancel))
}

fn project_core(
    image: SourceImage<'_>,
    map: &str,
    cancel: &CancellationToken,
) -> CompileResult<(SourceSnapshot, Vec<ExecutableModule>)> {
    check_owners(image.artifact, core_owners(), cancel)?;
    let source = core_sources(cancel)?;
    let evidence = project(image, map, core_owners(), &source, cancel)?;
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
    image: SourceImage<'_>,
    map: &str,
    owners: impl Iterator<Item = &'a ModuleIdentity>,
    source: &SourceSnapshot,
    cancel: &CancellationToken,
) -> CompileResult<Vec<ExecutableModule>> {
    let owners: Vec<_> = owners.collect();
    let evidence = bundled::read(
        map,
        image
            .artifact
            .executable_fingerprint(cancel)
            .map_err(|error| staging_error(error, cancel))?,
        owners.iter().copied(),
        cancel,
    )
    .map_err(|error| staging_error(error, cancel))?;

    for owner in owners {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let document = source
            .module(owner)
            .ok_or_else(|| staging_error(format_args!("missing source for {owner}"), cancel))?;
        let mut anchors = image
            .anchors
            .documents
            .iter()
            .filter(|anchor| anchor.uri == document.name());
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
            || anchor.byte_length != document.text().len() as u32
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

#[cfg(feature = "std-modules")]
fn check_shared_contracts<'a>(
    core: &CompactArtifact,
    standard: &CompactArtifact,
    owners: impl Iterator<Item = &'a ModuleIdentity>,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    let core = &core.program().program().modules;
    let standard = &standard.program().program().modules;
    for owner in owners {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let core = core.iter().find(|module| &module.identity == owner);
        let standard = standard.iter().find(|module| &module.identity == owner);
        if !core
            .zip(standard)
            .is_some_and(|(core, standard)| dependency_matches(core, standard))
        {
            return Err(staging_error(
                format_args!("Std carries a different dependency contract for {owner}"),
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
    use super::{SourceImage, project};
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
    use kagari_source::source_database::SourceSnapshot;
    use kagari_stdlib::{io, portable::compact_installation, selection::Selection};
    use kagari_types::{language::binding::future_declaration, ty::TyKind};
    use std::sync::{Arc, Mutex};

    const URI: &str = "memory://compact-sdk-task.kgr";
    const SOURCE: &str = include_str!("../../../tests/fixtures/compact-sdk-task.kgr");

    fn candidate(artifact: &CompactArtifact) -> SourceImage<'_> {
        SourceImage {
            artifact,
            anchors: artifact
                .program()
                .program()
                .source_manifest
                .as_ref()
                .unwrap(),
        }
    }

    #[test]
    fn staged_sdk_source_spawns_an_evaluated_future_from_stripped_artifact() {
        let cancel = CancellationToken::default();
        let images = generate_compact(false, &cancel).unwrap();
        let [core, groups @ ..] = images.as_slice() else {
            panic!("expected Core and Std candidates");
        };
        let pairs = Selection::all()
            .iter()
            .zip(
                groups
                    .iter()
                    .map(|image| (image.bytes.as_slice(), image.map.as_str())),
            )
            .collect::<Vec<_>>();
        let task_owner = ModuleIdentity::new("kagari-core", ["task"]).unwrap();
        let bytes = {
            let core_map = core.map.as_str();
            let core = CompactArtifact::from_bytes(&core.bytes, &cancel).unwrap();
            let core = candidate(&core);
            let standard = pairs
                .iter()
                .map(|(group, (bytes, _))| {
                    (*group, CompactArtifact::from_bytes(bytes, &cancel).unwrap())
                })
                .collect::<Vec<_>>();
            assert!(matches!(
                SourceProviders::capture_standard((core, core_map), Selection::all(), |_| Ok((core, core_map)), &cancel),
                Err(EmbeddingError::Source { message }) if message.contains("missing library image owner")
            ));
            let providers = SourceProviders::capture_standard(
                (core, core_map),
                Selection::all(),
                |group| {
                    Ok((
                        candidate(
                            &standard
                                .iter()
                                .find(|(other, _)| *other == group)
                                .unwrap()
                                .1,
                        ),
                        pairs.iter().find(|(other, _)| *other == group).unwrap().1.1,
                    ))
                },
                &cancel,
            )
            .unwrap();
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
                // A renamed or edited provider document cannot pass staging:
                // the bundled map requires the full owner selection, and the
                // anchor comparison runs against the packaged documents.
                let edited = SourceFile::new_in_module(
                    task_source.name(),
                    format!("{}\n// staged substitution probe", task_source.text()),
                    task_owner.clone(),
                )
                .unwrap();
                let impostor = Arc::new(impostor);
                for (replacement, reason) in [
                    (Arc::new(edited), "source anchor mismatch"),
                    (Arc::clone(&impostor), "missing source anchor"),
                ] {
                    let mut assembly = SourceSnapshot::default().assembly();
                    for file in packaged_modules() {
                        if file.module_identity() != &task_owner {
                            assembly.add_files([Arc::clone(file)]);
                        }
                    }
                    assembly.add_files([replacement]);
                    let staged = assembly.finish(&cancel).unwrap();
                    let error = project(core, core_map, super::core_owners(), &staged, &cancel)
                        .unwrap_err();
                    let EmbeddingError::Source { message } = error else {
                        panic!("unexpected staging failure: {error:?}");
                    };
                    assert_eq!(
                        message,
                        format!("bundled source providers: {reason} for {task_owner}")
                    );
                }
                let snapshot = engine.source_snapshot();
                let root = snapshot.module(checked.module_identity()).unwrap().id();
                let substituted = snapshot.include_files([impostor], &cancel).unwrap();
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
        let providers =
            compact_installation((&core.bytes, &core.map), &pairs, Some(output), &cancel).unwrap();
        assert_eq!(
            providers
                .run_task_scope_i32(program, "run", &cancel)
                .unwrap(),
            42
        );
        assert_eq!(*written.lock().unwrap(), ["spawned\n"]);
    }
}
