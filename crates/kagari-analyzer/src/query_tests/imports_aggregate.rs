use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::query_tests::imports_tests::{analyze, insert};
use kagari_base::span::Span;
use kagari_sema::{db::SemanticDb, resolver::resolved::project_name};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};

#[test]
fn imported_struct_initializers_and_nested_mutations_use_nominal_fields() {
    let mut db = SourceDatabase::default();
    let models = insert(
        &mut db,
        "models",
        "pub struct Inner { pub var number: i32 } pub struct Outer { pub val inner: Inner }",
    );
    let text = "use pkg::models as m; struct Inner { var number: bool } fn make() -> m::Outer { m::Outer { inner: m::Inner { number: 42 } } } fn update(x: m::Outer) -> i32 { x.inner.number += 1; x.inner.number }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    assert!(
        snapshot
            .module(models)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    for offset in [
        text.find("x.inner.number +=").unwrap(),
        text.rfind("x.inner.number").unwrap(),
    ] {
        let field = snapshot
            .queries()
            .definition_at(root, offset + "x.inner.".len(), &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(field.source_location().unwrap().file, models);
        assert_eq!(field.name, "number");
    }
    for (id, _) in file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .nodes
        .expressions()
    {
        if let Some(init) = file
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .type_table()
            .struct_init(id)
        {
            assert!(init.structure.module().path_eq(&["models"]));
            for field in init.fields.iter().flatten() {
                assert!(field.module().path_eq(&["models"]));
                assert_eq!(
                    file.analyze(&Default::default())
                        .unwrap()
                        .facts()
                        .aggregates
                        .field(field)
                        .unwrap()
                        .slot,
                    0
                );
            }
        }
    }
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_ok()
    );
}

#[test]
fn imported_inherent_method_navigation_uses_its_source_declaration() {
    let mut db = SourceDatabase::default();
    let model_text = "pub struct Data { val value: i32 } impl Data { pub fn read<T>(self, value: T) -> T { value } } pub fn make() -> Data { Data { value: 42 } }";
    let model = insert(&mut db, "model", model_text);
    let text = "use pkg::model::make; use pkg::model::Data::read as direct; fn main() -> i32 { make().read(42) } fn explicit() -> bool { direct(make(), true) }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    let cancel = Default::default();
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&cancel).unwrap().diagnostics();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let queries = FileQueries::new(file, &cancel).unwrap();
    let editor = snapshot.queries();
    let start = model_text.find("read<T>").unwrap();
    let location = snapshot
        .source(model)
        .unwrap()
        .span(Span::new(start, start + "read".len()));
    for (spelling, result, explicit_receiver) in [
        ("read(42)", BuiltinType::I32, false),
        ("direct(make()", BuiltinType::Bool, true),
    ] {
        let at = text.find(spelling).unwrap();
        let definition = editor.definition_at(root, at, &cancel).unwrap().unwrap();
        assert_eq!(definition.source_location(), location);
        let function = queries.source_function_at(at).unwrap();
        assert_eq!(function.id.unit.file, model);
        assert_eq!(function.site, &definition);
        let signature = queries.call_signature_at(at).unwrap();
        assert_eq!(signature.declaration, definition.id);
        assert_eq!(signature.result, Ty::builtin(result));
        let params = if explicit_receiver {
            let ((name, ty), rest) = signature.parameters.split_first().unwrap();
            assert_eq!(name, "self");
            assert!(
                matches!(ty.kind(), TyKind::Struct(data) if data.declaration.module().path_eq(&["model"]))
            );
            rest
        } else {
            &signature.parameters
        };
        assert_eq!(params, [("value".to_owned(), Ty::builtin(result))]);
    }
}

#[test]
fn incomplete_foreign_member_access_retains_the_nominal_receiver() {
    let mut db = SourceDatabase::default();
    insert(&mut db, "models", "pub struct Data { var count: i32 }");
    let text = "use pkg::models::Data; fn good() -> i32 { 42 } fn partial(x: Data) { x. }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    let file = snapshot.module(root).unwrap();
    assert!(
        !file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(
        matches!((FileQueries::new(file, &Default::default()).unwrap().member_receiver_type(text.find("x.").unwrap() + 2)).as_ref().map(|ty| ty.kind()), Some(TyKind::Struct(id)) if id.declaration.module().path_eq(&["models"]))
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.find("42").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
}

#[test]
fn imported_readonly_fields_and_initializer_errors_keep_receiver_facts() {
    let mut db = SourceDatabase::default();
    let models = insert(
        &mut db,
        "models",
        "pub struct Data { pub val fixed: i32, pub var count: i32 }",
    );
    let text = "use pkg::models::Data; fn bad(x: Data) { x.fixed = 1; x.count = true; } fn broken() -> Data { Data { count: true, extra: 2 } } fn good(x: Data) -> i32 { x.count }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::InvalidAssignmentTarget { .. }))
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::AssignmentTypeMismatch { .. }))
    );
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| matches!(d.kind, DiagnosticKind::InvalidStructInitializer { .. }))
            .count(),
        2
    );
    assert_eq!(
        snapshot
            .queries()
            .definition_at(root, text.find("fixed =").unwrap(), &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        models
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.rfind("x.count").unwrap() + 2),
        Some(Ty::builtin(BuiltinType::I32))
    );
}

#[test]
fn inferred_foreign_fields_invalidate_through_unchanged_function_facades() {
    let mut db = SourceDatabase::default();
    insert(&mut db, "models", "pub struct Data { pub var count: i32 }");
    let api = insert(
        &mut db,
        "api",
        "use pkg::models::Data; pub fn make() -> Data { Data { count: 1 } }",
    );
    let text = "use pkg::api::make; fn read() -> i32 { make().count }";
    let root = insert(&mut db, "root", text);

    let mut analysis = SemanticDb::default();
    let first = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(
        first
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    db.set(
        "mem://models",
        "pub struct Data { pub var count: bool }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();
    let second = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert_eq!(
        first.module(api).unwrap().source().revision(),
        second.module(api).unwrap().source().revision()
    );
    let [before, after] = [&first, &second].map(|snapshot| {
        let facts = snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts();
        let target = facts.names.imports.directives[0]
            .resolution
            .target()
            .unwrap();
        facts
            .imported_functions
            .get(&project_name(&facts.names.catalog, target, None).unwrap())
            .unwrap()
            .clone()
    });
    assert_eq!(before.signature, after.signature);
    assert_eq!(before.declaration, after.declaration);
    assert_eq!(before.site, after.site);
    assert_eq!(before.id.unit.file, api);
    assert_eq!(after.id.unit.file, api);

    assert!(
        second
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ReturnTypeMismatch { .. }))
    );
    assert_eq!(
        FileQueries::new(first.module(root).unwrap(), &Default::default())
            .unwrap()
            .type_at(text.find("make().count").unwrap() + "make().".len()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        FileQueries::new(second.module(root).unwrap(), &Default::default())
            .unwrap()
            .type_at(text.find("make().count").unwrap() + "make().".len()),
        Some(Ty::builtin(BuiltinType::Bool))
    );
}
