use crate::analysis::*;
use crate::tests::{authored_sources, with_standard_sources};
use crate::types::*;
use crate::{declarations::DeclarationId, hir::expr::ExprKind, typeck::table::CallTarget};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, PackageId};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::scalar::BuiltinType;

#[test]
fn selected_ordinary_calls_follow_edited_source_and_signatures() {
    let text = "fn first() -> i32 { 1 } fn answer(x: i32) -> String { \"ok\" } fn keep() -> String { answer(7) }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    let headers = db
        .declarations(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let DeclarationId::Definition(owner) = &headers
        .file(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let old = db
        .body(
            with_standard_sources(sources.snapshot()),
            owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert!(old.diagnostics().is_empty());
    let old_call = old
        .lowered()
        .module
        .nodes
        .expressions()
        .find(|(id, _)| old.type_table().call_resolution(*id).is_some())
        .unwrap()
        .0;
    let edited = text.replace("{ 1 }", "{ val n = 2; n }");
    sources
        .set("cache.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let current = db
        .body(
            with_standard_sources(sources.snapshot()),
            owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert!(current.type_table().call_resolution(old_call).is_none());
    let owner_path = old.definitions().resolve(*owner).unwrap().to_path();
    let mut fresh_database = AnalysisDatabase::default();
    let fresh_headers = fresh_database
        .declarations(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh_owner = fresh_headers
        .file(file)
        .unwrap()
        .declarations()
        .definitions()
        .lookup(&owner_path)
        .unwrap();
    let fresh = fresh_database
        .body(
            with_standard_sources(sources.snapshot()),
            &fresh_owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    current.type_table().assert_same_source_facts(
        current.definitions(),
        fresh.type_table(),
        fresh.definitions(),
        current.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
    sources
        .set(
            "cache.kgr",
            edited.replace("-> String { \"ok\" }", "-> i32 { x }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed = db
        .body(
            with_standard_sources(sources.snapshot()),
            owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert!(matches!(changed.diagnostics(), [diagnostic] if matches!(
        diagnostic.kind, DiagnosticKind::ReturnTypeMismatch { .. }
    )));
    let answer = old
        .lowered()
        .module
        .functions
        .iter()
        .find(|function| function.name == "answer")
        .unwrap();
    let old_resolution = old.type_table().call_resolution(old_call).unwrap();
    assert_eq!(old_resolution.target, CallTarget::Function(answer.id));
    assert_eq!(
        old_resolution.signature.as_ref().unwrap().return_type,
        TypeId::Builtin(BuiltinType::String)
    );
    assert!(old.diagnostics().is_empty());
}

#[test]
fn range_projection_helpers_are_private_to_the_core_ops_owner() {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module(
            "ops.kgr",
            ModuleIdentity {
                package: PackageId("client".into()),
                path: vec!["ops".into()],
            },
        )
        .unwrap();
    let name = "range_bound";
    let file = sources
        .set(
            "ops.kgr",
            format!("use core::ops::{name} as private_start; fn {name}() -> i32 {{ 42 }} fn lower() -> i32 {{ {name}() }}"),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = AnalysisDatabase::default();

    let snapshot = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let diagnostics = snapshot.file(file).unwrap().result().diagnostics();
    assert!(
        matches!(diagnostics, [diagnostic] if matches!(&diagnostic.kind,
            DiagnosticKind::ImportNotPublic { path } if path == "core::ops::range_bound")),
        "{diagnostics:?}"
    );
}

#[test]
fn imported_native_function_with_a_former_helper_name_keeps_its_declaration() {
    let mut docs = SourceDatabase::default();
    let sources = authored_sources(
        &mut docs,
        [
            (
                "demo",
                "",
                include_str!("../../../tests/fixtures/native/former_helper.kgr"),
            ),
            (
                "app",
                "main",
                include_str!("../../../tests/fixtures/native/former_helper_client.kgr"),
            ),
        ],
        &[("app", "demo", "demo")],
    );
    let file = sources
        .files()
        .find(|file| file.module_identity().package.0 == "app")
        .unwrap()
        .id();
    let owner = sources
        .files()
        .find(|file| file.module_identity().package.0 == "demo")
        .unwrap()
        .module_identity()
        .clone();
    let snapshot = AnalysisDatabase::default()
        .snapshot(sources, &Default::default())
        .unwrap();
    let file = snapshot.file(file).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let facts = file.result().facts();
    let definitions = file.definitions();
    let expected = definitions
        .lookup_child(
            definitions.lookup_root(&owner).unwrap(),
            DefinitionKind::Function,
            "get_field",
            0,
        )
        .unwrap();
    for (id, expr) in facts.lowered.module.nodes.expressions() {
        match expr.kind {
            ExprKind::Name { .. } => assert_eq!(
                facts
                    .imported_functions
                    .get(facts.names.expr_resolution(id).unwrap())
                    .unwrap()
                    .declaration,
                expected
            ),
            ExprKind::Call { .. } => assert_eq!(
                facts.typed.type_table.call_resolution(id).unwrap().target,
                CallTarget::SourceFunction(expected)
            ),
            _ => {}
        }
    }
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn partial_index_errors_do_not_hide_known_noninteger_index_types() {
    for (body, invalid) in [
        ("values[(1, missing)];", true),

        ("values[missing];", false),

    ] {
        let analysis = crate::tests::analyze_with_standard(
            &SourceFile::new(
                "partial-index.kgr",
                format!("fn bad(values: Vec<i32>) {{ {body} }} fn good() -> i32 {{ 42 }}"),
            ),
        )
        .expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().len(),
            1 + usize::from(invalid),
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::InvalidIndexTarget { .. })),
            invalid,
            "{body}"
        );
        assert!(analysis.into_codegen().is_err());
    }
}
*/

#[test]
fn selected_standard_variants_and_propagation_match_fresh_facts_after_an_edit() {
    let text = "fn first()->i32 { 1 } fn keep(x: Option<i32>)->Option<i32> { val y = Some(x?); match y { Some(n) => Some(n), None => None, } }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    let headers = db
        .declarations(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let DeclarationId::Definition(owner) = &headers
        .file(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let old = db
        .body(
            with_standard_sources(sources.snapshot()),
            owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert!(old.diagnostics().is_empty(), "{:?}", old.diagnostics());
    sources
        .set(
            "cache.kgr",
            text.replace("{ 1 }", "{ val n = 2; n }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let current = db
        .body(
            with_standard_sources(sources.snapshot()),
            owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    let owner_path = old.definitions().resolve(*owner).unwrap().to_path();
    let mut fresh_database = AnalysisDatabase::default();
    let fresh_headers = fresh_database
        .declarations(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh_owner = fresh_headers
        .file(file)
        .unwrap()
        .declarations()
        .definitions()
        .lookup(&owner_path)
        .unwrap();
    let fresh = fresh_database
        .body(
            with_standard_sources(sources.snapshot()),
            &fresh_owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    current.type_table().assert_same_source_facts(
        current.definitions(),
        fresh.type_table(),
        fresh.definitions(),
        current.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
}
