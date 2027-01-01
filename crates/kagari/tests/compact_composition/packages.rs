//! Compile source dependencies with their own module identity and provider lifetime.
use super::{covered, engines, input, standard, stripped_route};
use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_core_source::include_foundation;
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::{
    diagnostic::DiagnosticKind,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_types::language::Protocol;
use rstest::rstest;

pub(super) fn registered(
    provider: &str,
    caller: &str,
    alias: &str,
    module: ModuleIdentity,
    evidence: Vec<ExecutableModule>,
    cancel: &CancellationToken,
) -> CompactArtifact {
    let app = PackageId::new("language-test");
    let root = ModuleIdentity::root(app.clone());
    let external = module.package().clone();
    let packages = PackageEnvironment::new(
        [
            (external.clone(), PackageScope::default()),
            (
                app.clone(),
                PackageScope {
                    dependency_aliases: [(alias.to_owned(), external)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |path: &str, module| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: path.into(),
                    display_name: path.into(),
                    module,
                    text: input(path),
                }],
                packages.clone(),
                cancel,
            )
            .unwrap()
    };
    let configured = capture(provider, module);
    let session = SourceSession::standard(None, cancel)
        .unwrap()
        .with_providers(configured, evidence, cancel)
        .unwrap();
    let snapshot = session
        .prepare_snapshot(capture(caller, root.clone()), [&app], cancel)
        .unwrap();
    let entry = snapshot.module(&root).unwrap().id();
    let checked = session.compile_snapshot(snapshot, entry, cancel).unwrap();
    export(&checked, Default::default()).unwrap()
}

#[rstest]
#[case::blanket("provider", "blanket_traits/provider", "blanket_traits/caller")]
#[case::registered(
    "forwarding",
    "blanket_traits/registered-provider",
    "blanket_traits/registered-caller"
)]
#[case::conversion(
    "model",
    "conversion_traits/linking/model",
    "conversion_traits/linking/main"
)]
fn linked_applications(#[case] module: &str, #[case] dependency: &str, #[case] caller: &str) {
    let cancel = CancellationToken::default();
    let dependency = format!("language/{dependency}.kgr");
    let caller = format!("language/{caller}.kgr");
    let image = if module == "forwarding" {
        registered(
            &dependency,
            &caller,
            "pkg",
            ModuleIdentity::new("pkg", [module]).unwrap(),
            vec![],
            &cancel,
        )
    } else {
        let session = SourceSession::standard(None, &cancel).unwrap();
        let register = |name: &str, path: &str| {
            session
                .bind_module(path, ModuleIdentity::new("pkg", [name]).unwrap())
                .unwrap();
            session
                .set_source(path, input(path), SourceLayer::Base)
                .unwrap()
        };
        register(module, &dependency);
        let root = register("app", &caller);
        let snapshot = session.prepare_session_snapshot(&cancel).unwrap();
        let checked = session.compile_snapshot(snapshot, root, &cancel).unwrap();
        export(&checked, Default::default()).unwrap()
    };
    let files = image.to_packages(&cancel).unwrap();
    let (root, rest) = files.split_first().unwrap();
    let dependencies: Vec<_> = rest.iter().map(|file| file.bytes.as_slice()).collect();
    let source = standard(&cancel)
        .link(image.into_parts().0, &cancel)
        .unwrap();
    assert_eq!(
        source
            .runtime(Default::default())
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    for (engine, jit) in engines(|| standard(&cancel)) {
        let artifact =
            CompactArtifact::from_bytes_with_dependencies(&root.bytes, &dependencies, &cancel)
                .unwrap();
        assert!(artifact.source_package().is_none());
        let linked = engine.link(artifact.into_parts().0, &cancel).unwrap();
        let mut actor = linked.runtime(Default::default());
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
        for path in [&dependency, &caller] {
            stripped_route(path, jit, actor.jit_entries() > 0);
        }
    }
    covered("package", &dependency);
    covered("package", &caller);
}

#[test]
fn the_owner_cannot_override_primitive_formatting() {
    let path = "language/standard_traits/diagnostics/primitive-debug-override.kgr";
    let cancel = CancellationToken::default();
    // This deliberately extends Core in the semantic database. Ordinary
    // SDK provider capture correctly forbids editing the installed package.
    let owner =
        ModuleIdentity::new(Protocol::Debug.module().package().clone(), ["format_check"]).unwrap();
    let mut sources = SourceDatabase::default();
    sources.bind_module(path, owner).unwrap();
    let root = sources.set(path, input(path), SourceLayer::Base).unwrap();
    let sources = include_foundation(sources.snapshot(), &cancel).unwrap();
    let analysis = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let error = analysis.check_program(root, &cancel).unwrap_err();
    let ProgramCheckError::Diagnostics(diagnostics) = error else {
        panic!("{error:?}")
    };
    assert!(diagnostics.iter().any(|d| matches!(&d.diagnostic.kind, DiagnosticKind::InvalidTraitImpl{reason,..} if reason=="formatting for primitive types is supplied by the language")), "{diagnostics:?}");
    covered("diagnostic", path);
}
