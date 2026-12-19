//! Query integration samples the source-backed offline route; Sema owns semantic matrices.

use crate::file::FileQueries;
use crate::{
    AnalyzerQueries,
    query_tests::{definition_path, fixture_module, project_packages, set_fixture},
};
use kagari_base::{identity::DefinitionKind, span::Span};
use kagari_sema::{
    db::SemanticDb, declarations::DeclarationId, semantic::signatures::FunctionImplementation,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

// One semantic fixture owner; these assertions test navigation/call/documentation
// projections rather than duplicating the semantic mutability and error matrix.
const LIBRARY: &str =
    include_str!("../../../kagari-sema/tests/fixtures/analysis/external/library.kgr");
const CLIENT: &str =
    include_str!("../../../kagari-sema/tests/fixtures/analysis/external/client.kgr");

#[test]
fn score_selects_number_from_an_authored_export() {
    const SCORE: &str = include_str!("../../tests/fixtures/score.kgr");
    const NUMBER: &str = include_str!("../../tests/fixtures/native-number.kgr");
    let api = fixture_module("simulation", &["api"]);
    let cancel = Default::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = set_fixture(
        &mut sources,
        "score.kgr",
        fixture_module("client", &[]),
        SCORE,
    );
    let provider = set_fixture(
        &mut sources,
        "exports/simulation/api.kgr",
        api.clone(),
        NUMBER,
    );
    let inputs = |sources: &SourceDatabase| {
        project_packages(sources.snapshot(), &[("client", "game", "simulation")])
    };
    let snapshot = db.snapshot(inputs(&sources), &cancel).unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    snapshot.check_program(root, &cancel).unwrap();
    let offset = SCORE.find("number()").unwrap();
    let call = FileQueries::new(file, &Default::default())
        .unwrap()
        .call_signature_at(offset)
        .unwrap();
    let definition = snapshot
        .queries()
        .definition_at(root, offset, &Default::default())
        .unwrap()
        .unwrap();
    let start = NUMBER.find("number").unwrap();
    assert_eq!(definition.id, call.declaration);
    assert_eq!(
        definition.source_location(),
        snapshot
            .source(provider)
            .unwrap()
            .span(Span::new(start, start + "number".len()))
    );
    let DeclarationId::Definition(id) = call.declaration else {
        panic!("expected a named function");
    };
    assert_eq!(
        id,
        definition_path(api, &[(DefinitionKind::Function, "number")])
    );
    assert_eq!(call.result, Ty::builtin(BuiltinType::I32));

    sources
        .set(
            "score.kgr",
            SCORE.replace("number()", "number(1)"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let invalid = db.snapshot(inputs(&sources), &cancel).unwrap();
    let diagnostics = invalid
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    let [diagnostic] = diagnostics else {
        panic!("expected one arity diagnostic, got {diagnostics:?}");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::CallArityMismatch {
            function_name: "number".into(),
            expected: 0,
            found: 1,
        }
    );
}

#[test]
fn offline_native_queries_retain_real_declarations_and_complete_script_origins() {
    let mut sources = SourceDatabase::new("/exports").unwrap();
    let library = set_fixture(&mut sources, "api.kgr", fixture_module("api", &[]), LIBRARY);
    let root = set_fixture(
        &mut sources,
        "/project/main.kgr",
        fixture_module("project", &[]),
        CLIENT,
    );
    let mut db = SemanticDb::new("/project").unwrap();
    let input = project_packages(sources.snapshot(), &[("project", "api", "api")]);
    let snapshot = db.snapshot(input, &Default::default()).unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let queries = FileQueries::new(file, &Default::default()).unwrap();
    let child_offset = CLIENT.find("counter.child").unwrap() + "counter.".len();
    let child = snapshot
        .queries()
        .definition_at(root, child_offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(child.name, "child");
    assert_eq!(child.source_location().unwrap().file, library);
    assert_eq!(
        &LIBRARY[child.source_location().unwrap().range.start
            ..child.source_location().unwrap().range.end],
        "child"
    );
    assert_eq!(
        queries
            .field_at(child_offset)
            .map(DeclarationId::Definition)
            .as_ref(),
        Some(&child.id)
    );
    assert!(matches!(
        (queries.type_at(child_offset)).as_ref().map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));

    let new_offset = CLIENT.find("Counter::new").unwrap() + "Counter::".len();
    let new = queries.source_function_at(new_offset).unwrap();
    assert_eq!(new.signature.implementation, FunctionImplementation::Native);
    assert_eq!(new.site.source_location().unwrap().file, library);
    let docs = snapshot
        .queries()
        .documentation_at(root, new_offset, &Default::default())
        .unwrap()
        .unwrap();
    assert!(docs.documentation.contains("offline executable binding"));
    assert!(docs.written_signature.contains("native fn new"));
    assert_eq!(&docs.declaration, new.site);

    let echo = queries
        .call_signature_at(CLIENT.find("echo(true)").unwrap())
        .unwrap();
    assert_eq!(
        echo.parameters,
        vec![("value".into(), Ty::builtin(BuiltinType::Bool))]
    );
    assert_eq!(echo.result, Ty::builtin(BuiltinType::Bool));
    for witness in ["read()", "defaulted()", "embedded(kept)"] {
        let signature = queries
            .call_signature_at(CLIENT.find(witness).unwrap())
            .unwrap();
        assert_eq!(signature.result, Ty::builtin(BuiltinType::I32));
    }
    let candidates = queries
        .method_completions(CLIENT.find("counter.read").unwrap(), &Default::default())
        .unwrap();
    assert!(candidates.iter().any(|candidate| candidate.label == "echo"));
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.label == "defaulted")
    );
    assert!(
        !candidates
            .iter()
            .any(|candidate| candidate.label == "hidden")
    );

    let signature_file = snapshot.module(library).unwrap();
    let target = FileQueries::new(signature_file, &Default::default())
        .unwrap()
        .definition_at(LIBRARY.find("child: Child").unwrap() + "child: ".len())
        .unwrap();
    assert_eq!(target.name, "Child");
    assert_eq!(target.source_location().unwrap().file, library);
    let default_offset = LIBRARY.find("defaulted(self)").unwrap();
    let default = FileQueries::new(snapshot.module(library).unwrap(), &Default::default())
        .unwrap()
        .definition_at(default_offset)
        .unwrap();
    assert_eq!(default.name, "defaulted");
    assert_eq!(default.source_location().unwrap().file, library);
    drop(db);
    assert_eq!(
        snapshot
            .source(library)
            .unwrap()
            .span(docs.declaration.source_location().unwrap().range),
        Some(docs.declaration.source_location().unwrap())
    );
}
