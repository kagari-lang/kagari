use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::query_tests::imports_tests::{analyze, insert};
use kagari_sema::db::SemanticDb;
use kagari_types::ty::TyKind;
// Transparent aliases share runtime types while retaining source declaration identity.

use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]
fn type_alias_definition_scope_imports_reexports_and_navigation() {
    let mut sources = SourceDatabase::default();
    let library = insert(
        &mut sources,
        "library",
        "pub struct Model { pub val value: i32 } pub type Item = Model; pub type Values<T> = [T];",
    );
    insert(
        &mut sources,
        "facade",
        "pub use pkg::library::{Item as Renamed, Values};",
    );
    let text = "use pkg::facade::{Renamed, Values}; struct Model { val wrong: bool } fn build() -> Renamed { Renamed { value: 42 } } fn pass(x: Values<i32>) -> [i32] { x }";
    let root = insert(&mut sources, "root", text);
    let snapshot = analyze(&sources);
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    snapshot.check_program(root, &Default::default()).unwrap();
    let target = snapshot
        .queries()
        .definition_at(
            root,
            text.find("-> Renamed").unwrap() + 3,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(target.name, "Item");
    assert_eq!(target.source_location().unwrap().file, library);
    let signature = file
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|function| function.name == "build")
        .unwrap();
    let TyKind::Struct(nominal) = signature.return_type.kind() else {
        panic!("normalized struct");
    };
    assert!(nominal.declaration.module().path_eq(&["library"]));
}

#[test]
fn type_alias_navigation_and_binder_follow_a_neighboring_body_edit() {
    let text = "fn before() {} type Alias<T> = [T]; fn pass(x: Alias<i32>) -> [i32] { x }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("alias-reuse.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut database = SemanticDb::default();
    let old = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let old_file = old.module(id).unwrap();
    assert!(
        old_file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        old_file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let target = FileQueries::new(old_file, &Default::default())
        .unwrap()
        .definition_at(text.find("Alias<i32>").unwrap())
        .unwrap();
    let binder = FileQueries::new(old_file, &Default::default())
        .unwrap()
        .definition_at(text.find("[T]").unwrap() + 1)
        .unwrap();
    let edited = text.replace("fn before() {}", "fn before() { val n = 42; }");
    sources
        .set("alias-reuse.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let new = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = new.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(edited.find("Alias<i32>").unwrap())
            .unwrap()
            .id,
        target.id
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(edited.find("[T]").unwrap() + 1)
            .unwrap()
            .id,
        binder.id
    );
}
