use crate::file::FileQueries;
use crate::{
    AnalyzerQueries,
    query_tests::{definition_path, fixture_module, project_packages, set_fixture},
};
use kagari_base::identity::DefinitionKind;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};

const ECHO: &str = include_str!("../../tests/fixtures/native-echo.kgr");
const ECHO_TEXT: &str = include_str!("../../tests/fixtures/native-echo-text.kgr");
const PROVIDER: &str = "exports/demo.kgr";

fn inputs(sources: &SourceDatabase) -> SourceSnapshot {
    project_packages(sources.snapshot(), &[("pkg", "demo", "demo")])
}

#[test]
fn facade_bindings_keep_offline_host_identity_queries_and_revision_invalidation() {
    let mut sources = SourceDatabase::default();
    set_fixture(
        &mut sources,
        "facade.kgr",
        fixture_module("pkg", &["facade"]),
        include_str!("../../tests/fixtures/native-facade.kgr"),
    );
    set_fixture(
        &mut sources,
        "relay.kgr",
        fixture_module("pkg", &["relay"]),
        include_str!("../../tests/fixtures/native-relay.kgr"),
    );
    let text = include_str!("../../tests/fixtures/native-facade-client.kgr");
    let root = set_fixture(
        &mut sources,
        "root.kgr",
        fixture_module("pkg", &["root"]),
        text,
    );
    let demo = fixture_module("demo", &[]);
    let provider = set_fixture(&mut sources, PROVIDER, demo.clone(), ECHO);
    let mut db = SemanticDb::default();
    let echo = definition_path(demo, &[(DefinitionKind::Function, "echo")]);

    let old = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let file = old.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    old.check_program(root, &Default::default()).unwrap();
    for spelling in [
        "pkg::relay::call",
        "invoke(api",
        "api::echo",
        "relay::call(relay",
        "relay::service::echo",
    ] {
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .source_function_at(
                    text.find(spelling).unwrap()
                        + spelling.rfind("::").map_or(0, |colon| colon + 2),
                )
                .unwrap()
                .declaration,
            &echo
        );
    }

    sources
        .set(PROVIDER, ECHO_TEXT.into(), SourceLayer::Overlay)
        .unwrap();
    let current = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    assert_eq!(
        old.source(root).unwrap().revision(),
        current.source(root).unwrap().revision()
    );
    assert_ne!(
        old.source(provider).unwrap().revision(),
        current.source(provider).unwrap().revision()
    );
    let current_snapshot = current;
    let current = current_snapshot.module(root).unwrap();
    assert!(
        !current
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let offset = text.find("pkg::relay::call").unwrap() + "pkg::relay::".len();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .source_function_at(offset)
            .unwrap()
            .signature
            .return_type,
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        FileQueries::new(current, &Default::default())
            .unwrap()
            .source_function_at(offset)
            .unwrap()
            .signature
            .return_type,
        Ty::builtin(BuiltinType::String)
    );
    let call_offset = text.find("api::echo").unwrap() + "api::".len();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .call_signature_at(call_offset)
            .unwrap()
            .result,
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        FileQueries::new(current, &Default::default())
            .unwrap()
            .call_signature_at(call_offset)
            .unwrap()
            .result,
        Ty::builtin(BuiltinType::String)
    );
    assert_eq!(
        old.queries()
            .documentation_at(root, call_offset, &Default::default())
            .unwrap()
            .unwrap()
            .documentation,
        "Echo an integer"
    );
    assert_eq!(
        current_snapshot
            .queries()
            .documentation_at(root, call_offset, &Default::default())
            .unwrap()
            .unwrap()
            .documentation,
        "Now returns text"
    );
}

#[test]
fn host_facades_do_not_override_local_shadowing_or_duplicate_export_errors() {
    for facade in [
        "pub use demo::echo as invoke;",
        "pub use demo::echo as invoke; pub use demo::echo as invoke;",
    ] {
        let mut sources = SourceDatabase::default();
        set_fixture(
            &mut sources,
            "facade.kgr",
            fixture_module("pkg", &["facade"]),
            facade,
        );
        let text = "use pkg::facade::invoke; fn bad() { val invoke = 1; invoke(2); } fn good() -> i32 { 7 }";
        let root = set_fixture(
            &mut sources,
            "root.kgr",
            fixture_module("pkg", &["root"]),
            text,
        );
        let mut db = SemanticDb::default();
        set_fixture(&mut sources, PROVIDER, fixture_module("demo", &[]), ECHO);
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.module(root).unwrap();
        assert!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .source_function_at(text.find("invoke(2)").unwrap())
                .is_none()
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind('7').unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
        );
        assert!(snapshot.check_program(root, &Default::default()).is_err());
    }
}

#[test]
fn invalid_imports_and_calls_keep_neighbor_facts_but_block_codegen() {
    let cases = [
        (
            "use missing::echo; fn good() -> i32 { 42 }",
            "KG_RESOLVE_UNKNOWN_NAME",
        ),
        (
            "use demo::echo as same; use demo::echo as same; fn good() -> i32 { 42 }",
            "KG_RESOLVE_DUPLICATE_IMPORT",
        ),
        (
            "use demo::echo as good; fn good() -> i32 { 42 }",
            "KG_RESOLVE_DUPLICATE_IMPORT",
        ),
        (
            "fn bad() { demo::echo(true); } fn good() -> i32 { 42 }",
            "KG_TYPE_ARGUMENT_TYPE_MISMATCH",
        ),
    ];
    for (text, code) in cases {
        let mut sources = SourceDatabase::default();
        let file = set_fixture(&mut sources, "bad.kgr", fixture_module("pkg", &[]), text);
        let mut database = SemanticDb::default();
        set_fixture(&mut sources, PROVIDER, fixture_module("demo", &[]), ECHO);
        let snapshot = database
            .snapshot(inputs(&sources), &Default::default())
            .unwrap();
        let analysis = snapshot.module(file).unwrap();
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == code),
            "{text}: {:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
        );
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .type_at(text.rfind("42").unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
        );
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
    }
}
