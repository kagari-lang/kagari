use crate::{
    graph::{GraphLimits, ResolvedGraph},
    host::HostSourcePackage,
    identity::PackageFamily,
    lock::ResolutionOptions,
    modules::ModuleLimits,
    snapshot::ProgramInputs,
    test_support as support,
    workspace::{WorkspaceInputs, WorkspaceLimits},
};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use std::{collections::BTreeMap, sync::Arc};

fn capture(
    files: &[(&str, &str)],
    hosts: BTreeMap<String, Arc<HostSourcePackage>>,
) -> ProgramInputs {
    let input = support::sources(files);
    let cancel = CancellationToken::default();
    let workspace = WorkspaceInputs::load(
        &input,
        "",
        WorkspaceLimits::default(),
        Default::default(),
        &cancel,
    )
    .unwrap();
    let graph = ResolvedGraph::resolve(
        &input,
        &workspace,
        &hosts,
        None,
        ResolutionOptions::default(),
        GraphLimits::default(),
        &cancel,
    )
    .unwrap();
    graph
        .capture(
            &input,
            &graph.members()[""],
            ModuleLimits::default(),
            &cancel,
        )
        .unwrap()
}

fn rules(source_id: &str, body: &str) -> Arc<HostSourcePackage> {
    Arc::new(
        HostSourcePackage::new(
            PackageFamily::host(source_id, "rules").unwrap(),
            "rev1",
            "[package]\nname = 'rules'\nversion = '1.0.0'",
            support::sources_with_id(source_id, &[("src/lib.kgr", body)]),
            &CancellationToken::default(),
        )
        .unwrap(),
    )
}

#[test]
fn each_package_resolves_its_own_alias_and_cannot_import_transitive_dependencies() {
    let hosts: BTreeMap<_, _> = [
        (
            "integer".into(),
            rules("example/integer", "pub fn value() -> i32 { 7 }"),
        ),
        (
            "boolean".into(),
            rules("example/boolean", "pub fn value() -> bool { true }"),
        ),
    ]
    .into();
    for (body, accepted) in [
        ("pub fn run() -> i32 { left::value() }", true),
        ("pub fn run() -> i32 { rules::value() }", false),
    ] {
        let input = capture(
            &[
                (
                    "Kagari.toml",
                    "[package]\nname = 'app'\nversion = '1.0.0'\n[workspace]\n[dependencies]\nleft = { path = 'left' }\nright = { path = 'right' }",
                ),
                ("src/lib.kgr", body),
                (
                    "left/Kagari.toml",
                    "[package]\nname = 'left'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'integer' }",
                ),
                (
                    "left/src/lib.kgr",
                    "pub fn value() -> i32 { rules::value() }",
                ),
                (
                    "right/Kagari.toml",
                    "[package]\nname = 'right'\nversion = '1.0.0'\n[dependencies]\nrules = { host = 'boolean' }",
                ),
                (
                    "right/src/lib.kgr",
                    "pub fn value() -> bool { rules::value() }",
                ),
            ],
            hosts.clone(),
        );
        let mut database = SourceDatabase::default();
        let source = input
            .source_snapshot(&mut database, &Default::default())
            .unwrap();
        let root = source
            .files()
            .find(|file| {
                file.module_identity().package() == &input.root().family.package_id()
                    && file.module_identity().is_root()
            })
            .unwrap()
            .id();
        let analysis = SemanticDb::default()
            .snapshot(source, &Default::default())
            .unwrap();
        let result = analysis.check_program(root, &Default::default());
        assert_eq!(
            result.is_ok(),
            accepted,
            "{:?}",
            analysis
                .module(root)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
        );
    }
}

#[test]
fn acquired_bodies_are_checked_but_only_participating_errors_block_the_program() {
    for (root, child, dependency) in [
        ("fn main() {}", "", "fn broken() -> i32 { true }"),
        ("mod child; fn main() {}", "fn broken() -> i32 { true }", ""),
    ] {
        let input = capture(
            &[
                (
                    "Kagari.toml",
                    "[package]\nname = 'app'\nversion = '1.0.0'\n[workspace]\n[dependencies]\ndep = { path = 'dep' }",
                ),
                ("src/lib.kgr", root),
                ("src/child.kgr", child),
                (
                    "dep/Kagari.toml",
                    "[package]\nname = 'dep'\nversion = '1.0.0'",
                ),
                ("dep/src/lib.kgr", dependency),
            ],
            BTreeMap::new(),
        );
        let source = input
            .source_snapshot(&mut SourceDatabase::default(), &Default::default())
            .unwrap();
        let root = source
            .files()
            .find(|file| {
                file.module_identity().package() == &input.root().family.package_id()
                    && file.module_identity().is_root()
            })
            .unwrap()
            .id();
        let analysis = SemanticDb::default()
            .snapshot(source, &Default::default())
            .unwrap();
        let broken = analysis
            .modules()
            .find(|file| file.source().text().contains("fn broken"))
            .unwrap();
        assert!(
            broken
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::ReturnTypeMismatch { .. }))
        );
        let program = analysis.check_program(root, &Default::default());
        if child.is_empty() {
            program.unwrap();
        } else {
            let Err(ProgramCheckError::Diagnostics(errors)) = program else {
                panic!("expected the child body's error")
            };
            assert!(errors.iter().any(|error| error.file == broken.source().id()
                && matches!(
                    error.diagnostic.kind,
                    DiagnosticKind::ReturnTypeMismatch { .. }
                )));
        }
    }
}

#[test]
fn unnamed_root_paths_and_package_visibility_work_across_external_and_inline_modules() {
    let input = capture(
        &[
            ("Kagari.toml", "[package]\nname = 'app'\nversion = '1.0.0'"),
            (
                "src/lib.kgr",
                "pub(crate) fn base() -> i32 { 1 } mod a; mod b { pub(crate) fn call() -> i32 { super::base() } } pub fn run() -> i32 { self::a::call() }",
            ),
            (
                "src/a.kgr",
                "use crate::b::call as sibling; pub(crate) fn call() -> i32 { sibling() }",
            ),
        ],
        BTreeMap::new(),
    );
    let source = input
        .source_snapshot(&mut SourceDatabase::default(), &Default::default())
        .unwrap();
    let root = source
        .files()
        .find(|file| file.module_identity().is_root())
        .unwrap()
        .id();
    let analysis = SemanticDb::default()
        .snapshot(source, &Default::default())
        .unwrap();
    let errors = analysis
        .module_graph()
        .modules()
        .flat_map(|(_, node)| {
            analysis
                .module(node.file)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .to_vec()
        })
        .collect::<Vec<_>>();
    assert!(errors.is_empty(), "{errors:?}");
    analysis.check_program(root, &Default::default()).unwrap();
}

#[test]
fn retained_snapshots_keep_old_signatures_when_dependency_text_changes_without_root_edits() {
    let mut database = SourceDatabase::default();
    let mut analysis_database = SemanticDb::default();
    let mut old = None;
    let mut root_revision = None;
    for (body, accepted) in [
        ("pub fn value() -> i32 { 1 }", true),
        ("pub fn value() -> bool { true }", false),
    ] {
        let input = capture(
            &[
                (
                    "Kagari.toml",
                    "[package]\nname = 'app'\nversion = '1.0.0'\n[workspace]\n[dependencies]\ndep = { path = 'dep' }",
                ),
                ("src/lib.kgr", "pub fn run() -> i32 { dep::value() }"),
                (
                    "dep/Kagari.toml",
                    "[package]\nname = 'dep'\nversion = '1.0.0'",
                ),
                ("dep/src/lib.kgr", body),
            ],
            BTreeMap::new(),
        );
        let source = input
            .source_snapshot(&mut database, &Default::default())
            .unwrap();
        let root = source
            .files()
            .find(|file| file.module_identity().package() == &input.root().family.package_id())
            .unwrap();
        if let Some(previous) = root_revision {
            assert_eq!(root.revision(), previous);
        }
        root_revision = Some(root.revision());
        let root = root.id();
        let snapshot = analysis_database
            .snapshot(source, &Default::default())
            .unwrap();
        assert_eq!(
            snapshot.check_program(root, &Default::default()).is_ok(),
            accepted,
            "{:?}",
            snapshot
                .module(root)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
        );
        if accepted {
            old = Some((snapshot, root));
        }
    }
    let (old, root) = old.unwrap();
    old.check_program(root, &Default::default()).unwrap();
}

#[test]
fn alias_only_replacement_removes_old_package_inputs_without_mutating_retained_snapshots() {
    let mut database = SourceDatabase::default();
    let mut analysis = SemanticDb::default();
    let mut previous = None;
    for (key, body, accepted) in [
        ("integer", "pub fn value() -> i32 { 1 }", true),
        ("boolean", "pub fn value() -> bool { true }", false),
    ] {
        let input = capture(
            &[
                (
                    "Kagari.toml",
                    &format!(
                        "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\ndep = {{ package = 'rules', host = '{key}' }}"
                    ),
                ),
                ("src/lib.kgr", "pub fn run() -> i32 { dep::value() }"),
            ],
            [(key.to_string(), rules(&format!("example/{key}"), body))].into(),
        );
        let source = input
            .source_snapshot(&mut database, &Default::default())
            .unwrap();
        assert_eq!(source.files().count(), 2);
        let root = source
            .files()
            .find(|file| file.module_identity().package() == &input.root().family.package_id())
            .unwrap()
            .id();
        let snapshot = analysis.snapshot(source, &Default::default()).unwrap();
        assert_eq!(
            snapshot.check_program(root, &Default::default()).is_ok(),
            accepted,
            "{:?}",
            snapshot
                .module(root)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
        );
        if accepted {
            previous = Some((snapshot, root));
        }
    }
    let (old, root) = previous.unwrap();
    old.check_program(root, &Default::default()).unwrap();
}

#[test]
fn referenced_packages_supply_impls_without_importing_their_names() {
    #[derive(Debug)]
    enum Expected {
        Selected,
        MissingImpl,
        Overlap,
    }

    for (references, expected) in [
        ("", Expected::MissingImpl),
        (
            "mod extension { pub struct Tag {} } fn local(value: extension::Tag) {}",
            Expected::MissingImpl,
        ),
        ("use extension::Tag;", Expected::Selected),
        ("use extension as _; use model as _;", Expected::Selected),
        ("fn witness(value: extension::Tag) {}", Expected::Selected),
        ("fn witness() { extension::marker(); }", Expected::Selected),
        (
            "fn witness() -> model::Message { extension::Event { n: 1 } }",
            Expected::Selected,
        ),
        (
            "fn witness(message: model::Message) -> i32 { match message { extension::Event { n } => n } }",
            Expected::Selected,
        ),
        ("fn witness(value: bridge::Token) {}", Expected::Selected),
        ("use extension as _; use conflict as _;", Expected::Overlap),
    ] {
        let input = capture(
            &[
                (
                    "Kagari.toml",
                    "[package]\nname = 'app'\nversion = '1.0.0'\n[workspace]\nmembers = ['model', 'extension', 'conflict', 'bridge']\n[dependencies]\nmodel = { path = 'model' }\nextension = { path = 'extension' }\nconflict = { path = 'conflict' }\nbridge = { path = 'bridge' }",
                ),
                (
                    "src/lib.kgr",
                    include_str!("../../tests/fixtures/implementation-only/app.kgr"),
                ),
                ("src/inputs.kgr", references),
                (
                    "bridge/Kagari.toml",
                    "[package]\nname = 'bridge'\nversion = '1.0.0'\n[dependencies]\nextension = { path = '../extension' }",
                ),
                ("bridge/src/lib.kgr", "pub use extension::Tag as Token;"),
                (
                    "model/Kagari.toml",
                    "[package]\nname = 'model'\nversion = '1.0.0'",
                ),
                (
                    "model/src/lib.kgr",
                    include_str!("../../tests/fixtures/implementation-only/model.kgr"),
                ),
                (
                    "extension/Kagari.toml",
                    "[package]\nname = 'extension'\nversion = '1.0.0'\n[dependencies]\nmodel = { path = '../model' }",
                ),
                (
                    "extension/src/lib.kgr",
                    include_str!("../../tests/fixtures/implementation-only/extension.kgr"),
                ),
                (
                    "conflict/Kagari.toml",
                    "[package]\nname = 'conflict'\nversion = '1.0.0'\n[dependencies]\nmodel = { path = '../model' }\nextension = { path = '../extension' }",
                ),
                (
                    "conflict/src/lib.kgr",
                    include_str!("../../tests/fixtures/implementation-only/conflict.kgr"),
                ),
            ],
            BTreeMap::new(),
        );
        let source = input
            .source_snapshot(&mut SourceDatabase::default(), &Default::default())
            .unwrap();
        let root = source
            .files()
            .find(|file| {
                file.module_identity().package() == &input.root().family.package_id()
                    && file.module_identity().is_root()
            })
            .unwrap()
            .id();
        let snapshot = SemanticDb::default()
            .snapshot(source, &Default::default())
            .unwrap();
        match (expected, snapshot.check_program(root, &Default::default())) {
            (Expected::Selected, Ok(_)) => {}
            (Expected::MissingImpl, Err(ProgramCheckError::Diagnostics(diagnostics))) => assert!(
                matches!(diagnostics.as_slice(), [error] if error.file == root && matches!(
                    &error.diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "read"
                )),
                "{diagnostics:?}"
            ),
            (Expected::Overlap, Err(ProgramCheckError::Diagnostics(diagnostics))) => assert!(
                diagnostics.iter().any(|error| error.file == root && matches!(
                    &error.diagnostic.kind,
                    DiagnosticKind::InvalidTraitImpl { trait_name, reason, .. }
                        if trait_name == "Read" && reason.starts_with("overlapping implementations")
                )),
                "{diagnostics:?}"
            ),
            (expected, result) => panic!("expected {expected:?}, got {result:?}"),
        }
    }
}

#[test]
fn public_export_graph_preserves_aliases_cycles_and_the_separate_private_entry() {
    let input = capture(
        &[
            ("Kagari.toml", "[package]\nname = 'app'\nversion = '1.0.0'"),
            (
                "src/lib.kgr",
                "mod hidden { pub fn calculate() -> i32 { 7 } } pub use crate::hidden::calculate as damage; pub mod api { pub fn tick() -> bool { true } } pub fn api() -> i32 { 0 } pub use crate as again; fn main() {} fn secret() {} pub(crate) fn sibling() {} pub fn generic<T>(value: T) -> T { value } pub fn concrete() -> i32 { generic(3) }",
            ),
        ],
        BTreeMap::new(),
    );
    let source = input
        .source_snapshot(&mut SourceDatabase::default(), &Default::default())
        .unwrap();
    let root = source
        .files()
        .find(|file| file.module_identity().is_root())
        .unwrap()
        .id();
    let snapshot = SemanticDb::default()
        .snapshot(source, &Default::default())
        .unwrap();
    let program = snapshot.check_program(root, &Default::default()).unwrap();
    let identity = program.root().lowered.source.module_identity();
    let exports = program.exports();
    let damage = exports.function(identity, "damage").unwrap();
    assert_eq!(
        program.function_definition(damage).unwrap().name,
        "calculate"
    );
    assert_eq!(
        exports.function(identity, "again::again::damage"),
        Some(damage)
    );
    let api = identity.child("api").unwrap();
    assert_eq!(
        exports.function(identity, "api::tick").unwrap(),
        exports.function(&api, "tick").unwrap(),
    );
    let hidden = identity.child("hidden").unwrap();
    assert!(program.dependencies(&hidden).is_some());
    assert!(exports.function(&hidden, "calculate").is_none());
    assert!(exports.function(identity, "api").is_some());
    assert!(exports.function(identity, "concrete").is_some());
    let generic = exports.function(identity, "generic").unwrap();
    assert!(
        !program
            .function_definition(generic)
            .unwrap()
            .generic_params
            .is_empty()
    );
    for private in [
        "hidden::calculate",
        "main",
        "secret",
        "sibling",
        "api::",
        "::damage",
    ] {
        assert!(exports.function(identity, private).is_none(), "{private}");
    }
    let oversized = format!("{}damage", "again::".repeat(64));
    assert!(exports.function(identity, &oversized).is_none());
    assert_eq!(
        program
            .function_definition(exports.entry().unwrap())
            .unwrap()
            .name,
        "main"
    );
}
