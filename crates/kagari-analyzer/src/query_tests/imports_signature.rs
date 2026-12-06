use crate::file::FileQueries;
use crate::query_tests::imports_tests::{analyze, insert};
use kagari_sema::db::SemanticDb;
use kagari_sema::typeck::table::CallTarget;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn signatures_and_imported_calls_survive_dependency_body_errors() {
    let mut db = SourceDatabase::default();
    let library = insert(
        &mut db,
        "library",
        "pub fn echo(x: i32) -> i32 { missing } fn broken(x: Absent) -> Absent { unknown } const BAD: i32 = 1 / 0;",
    );
    let text = "use pkg::library as lib; fn good() -> i32 { lib::echo(42) } fn bad() { lib::echo(true); lib::echo(); }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    let file = snapshot.module(root).unwrap();
    let signature = FileQueries::new(file, &Default::default())
        .unwrap()
        .source_function_at(text.find("lib::echo(42)").unwrap() + "lib::".len())
        .unwrap();
    assert_eq!(signature.id.unit.file, library);
    assert_eq!(
        signature.signature.return_type,
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.find("lib::echo(42)").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .map(|d| d.kind.code())
            .collect::<Vec<_>>(),
        [
            "KG_TYPE_ARGUMENT_TYPE_MISMATCH",
            "KG_TYPE_CALL_ARITY_MISMATCH"
        ]
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .module
            .nodes
            .expressions()
            .any(|(id, _)| {
                file.analyze(&Default::default())
                    .unwrap()
                    .facts()
                    .typed
                    .type_table()
                    .call_resolution(id)
                    .is_some_and(|call| {
                        call.target == CallTarget::SourceFunction(signature.declaration.clone())
                    })
            })
    );
    let library = snapshot.module(library).unwrap();
    assert!(
        library
            .signatures(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .all(|d| matches!(d.kind, DiagnosticKind::UnknownType { .. }))
    );
    assert!(
        library
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len()
            > library
                .signatures(&Default::default())
                .unwrap()
                .diagnostics()
                .len()
    );
    let broken = library
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|f| f.name == "broken")
        .unwrap();
    assert_eq!(broken.params[0].ty, Ty::error());
    assert_eq!(broken.return_type, Ty::error());
}

#[test]
fn imported_nominal_signatures_distinguish_same_named_types() {
    let mut db = SourceDatabase::default();
    for module in ["left", "right"] {
        insert(
            &mut db,
            module,
            "pub struct Value { val number: i32 } pub fn make() -> Value { Value { number: 1 } } pub fn accept(value: Value) -> i32 { value.number }",
        );
    }
    let text = "use pkg::left as l; use pkg::right as r; fn good() -> i32 { l::accept(l::make()) } fn bad() -> i32 { l::accept(r::make()) }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    for (_, node) in snapshot.module_graph().modules() {
        if node.file != root {
            let diagnostics = snapshot
                .module(node.file)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .diagnostics();
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
        }
    }
    let file = snapshot.module(root).unwrap();
    assert_eq!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len(),
        1,
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    assert!(matches!(
        file.analyze(&Default::default()).unwrap().diagnostics()[0].kind,
        DiagnosticKind::ArgumentTypeMismatch { .. }
    ));
    let left = FileQueries::new(file, &Default::default())
        .unwrap()
        .source_function_at(text.find("l::make()").unwrap() + "l::".len())
        .unwrap();
    let right = FileQueries::new(file, &Default::default())
        .unwrap()
        .source_function_at(text.find("r::make()").unwrap() + "r::".len())
        .unwrap();
    assert_ne!(left.signature.return_type, right.signature.return_type);
    assert_ne!(left.declaration, right.declaration);
}

#[test]
fn facade_signature_changes_retype_unchanged_transitive_callers() {
    let mut db = SourceDatabase::default();
    insert(&mut db, "library", "pub fn value() -> i32 { 1 }");
    let facade = insert(&mut db, "facade", "pub use pkg::library::value;");
    let text = "use pkg::facade::value; fn main() -> i32 { val x = value(); x }";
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
    let old_binding = FileQueries::new(first.module(root).unwrap(), &Default::default())
        .unwrap()
        .definition_at(text.rfind("x }").unwrap())
        .unwrap()
        .clone();
    db.set(
        "mem://library",
        "pub fn value() -> bool { true }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();
    let second = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert_eq!(
        first.module(facade).unwrap().source().revision(),
        second.module(facade).unwrap().source().revision()
    );
    assert_eq!(
        first.module(root).unwrap().source().revision(),
        second.module(root).unwrap().source().revision()
    );

    assert!(
        second
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .get(&old_binding.id)
            .is_none()
    );
    assert_eq!(
        first
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .get(&old_binding.id),
        Some(&old_binding)
    );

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
    let offset = text.rfind("value()").unwrap();
    assert_eq!(
        FileQueries::new(first.module(root).unwrap(), &Default::default())
            .unwrap()
            .source_function_at(offset)
            .unwrap()
            .signature
            .return_type,
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        FileQueries::new(second.module(root).unwrap(), &Default::default())
            .unwrap()
            .source_function_at(offset)
            .unwrap()
            .signature
            .return_type,
        Ty::builtin(BuiltinType::Bool)
    );
}

#[test]
fn cyclic_modules_keep_signatures_and_can_generate_code() {
    let mut db = SourceDatabase::default();
    let text = "use pkg::b; pub fn a() -> i32 { b::b() }";
    let a = insert(&mut db, "a", text);
    insert(&mut db, "b", "use pkg::a; pub fn b() -> i32 { a::a() }");
    let snapshot = analyze(&db);
    let file = snapshot.module(a).unwrap();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.find("b::b()").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_ok()
    );
}
