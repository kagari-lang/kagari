use crate::{
    db::SemanticDb,
    declarations::DeclarationId,
    tests::{
        imports::{analyze, insert},
        with_standard_sources,
    },
    typeck::table::{CallTarget, ResolvedTypeTarget},
};
use kagari_hir::{hir::expr::ExprKind, imports::ResolvedTarget};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{names::NameNamespace, ty::TyKind};

#[test]
fn module_facade_bindings_share_canonical_type_and_call_targets() {
    let mut db = SourceDatabase::default();
    let library = insert(
        &mut db,
        "library",
        "pub struct Data { pub val value: i32 } pub fn answer() -> i32 { 7 } pub fn Data() -> i32 { 3 }",
    );
    insert(
        &mut db,
        "facade",
        "pub use pkg::library as api; pub use pkg::library::*; pub use std::collections::Vec::new; pub use std::collections;",
    );
    let text = include_str!("../../../tests/fixtures/analysis/module_facade.kgr");
    let root = insert(&mut db, "root", text);
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(with_standard_sources(db.snapshot()), &cancel)
        .unwrap();
    let result = snapshot.module(root).unwrap().analyze(&cancel).unwrap();
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    snapshot.check_program(root, &cancel).unwrap();
    let facts = result.facts();
    let directive = facts
        .names
        .imports
        .directives
        .iter()
        .find(|directive| {
            directive
                .span
                .is_some_and(|span| text[span.range.start..span.range.end].contains("Data"))
        })
        .expect("dual-namespace import");
    let targets = directive.resolution.targets().collect::<Vec<_>>();
    assert_eq!(targets.len(), 2, "{targets:?}");
    let target = |namespace| {
        let ResolvedTarget::Source(source) = targets
            .iter()
            .find(|target| target.namespace() == namespace)
            .unwrap()
        else {
            panic!("expected a source declaration in {namespace:?}");
        };
        assert_eq!(source.unit.file, library);
        facts.names.catalog.source_definition(source).unwrap()
    };
    let type_target = target(NameNamespace::Type);
    let value_target = target(NameNamespace::Value);
    assert_ne!(type_target, value_target);

    let module = &facts.lowered.module;
    let table = &facts.typed.type_table;
    let (return_type, _) = module
        .nodes
        .type_ref_sites()
        .find(|(_, span)| &text[span.start..span.end] == "lib::Data")
        .unwrap();
    assert_eq!(
        table.type_ref(return_type).unwrap().target,
        Some(ResolvedTypeTarget::Source(type_target.clone()))
    );

    let call_target = |spelling| {
        module
            .nodes
            .expressions()
            .find_map(|(id, expr)| {
                let ExprKind::Call { callee, .. } = &expr.kind else {
                    return None;
                };
                let span = module.expr_span(*callee);
                (&text[span.start..span.end] == spelling)
                    .then(|| table.call_resolution(id).unwrap().target)
            })
            .unwrap()
    };
    assert_eq!(
        call_target("Item"),
        CallTarget::SourceFunction(value_target.clone())
    );
    let CallTarget::SourceFunction(answer) = call_target("lib::answer") else {
        panic!("qualified answer must be a source function");
    };
    assert_eq!(answer.name(), Some("answer"));
    assert_eq!(answer.module(), type_target.module());
    let constructor = call_target("facade::new");
    assert_eq!(constructor, call_target("facade::collections::Vec::new"));
    let CallTarget::SourceFunction(constructor) = constructor else {
        panic!("both routes must resolve to the authored Script constructor");
    };
    assert_eq!(constructor.module().package().as_str(), "kagari-std");
    assert!(
        constructor
            .module()
            .path_eq(&["collections", "sequence", "vec"])
    );
    assert_eq!(constructor.name(), Some("new"));
}

#[test]
fn unchanged_signature_imports_observe_transitive_type_visibility_edits() {
    let mut db = SourceDatabase::default();
    let provider = insert(&mut db, "types", "pub struct Data { val value: i32 }");
    insert(&mut db, "facade", "pub use pkg::types::Data;");
    let text = "use pkg::facade::Data; fn pass(x: Data) -> Data { x } fn good() -> i32 { 42 }";
    let root = insert(&mut db, "root", text);
    let mut analysis = SemanticDb::default();
    let old = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    let old_file = old.module(root).unwrap();
    let data = old
        .module(provider)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .declarations
        .iter()
        .find(|declaration| declaration.name == "Data")
        .unwrap();
    db.set(
        "mem://types",
        "struct Data { val value: i32 }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();

    let changed = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    let file = changed.module(root).unwrap();
    assert_eq!(file.source().revision(), old_file.source().revision());
    let fresh = analyze(&db);
    file.signatures(&Default::default())
        .unwrap()
        .assert_same_source_facts(
            fresh
                .module(root)
                .unwrap()
                .signatures(&Default::default())
                .unwrap(),
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena(),
            fresh
                .module(root)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena(),
        );
    assert_eq!(
        file.analyze(&Default::default()).unwrap().diagnostics(),
        fresh
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    assert!(
        file.signatures(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::UnknownType { .. }))
    );
    let pass = old_file
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|function| function.name == "pass")
        .unwrap();
    let TyKind::Struct(ty) = pass.return_type.kind() else {
        panic!("the retained signature must still resolve Data");
    };
    assert_eq!(data.id, DeclarationId::Definition(ty.declaration.clone()));
    assert!(
        old_file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}
