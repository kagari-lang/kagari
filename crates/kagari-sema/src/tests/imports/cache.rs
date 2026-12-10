use crate::db::SemanticDb;
use crate::{declarations::DeclarationId, tests::imports::insert};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};

#[test]
fn selected_body_follows_the_current_transitive_alias_target() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "library",
        "pub fn number() -> i32 { 1 } pub fn flag() -> bool { true }",
    );
    insert(
        &mut sources,
        "exports",
        "pub use pkg::library::{number as selected, flag as spare};",
    );
    insert(&mut sources, "facade", "pub use pkg::exports::*;");
    let root = insert(
        &mut sources,
        "root",
        "use pkg::facade as m; fn main() -> i32 { m::selected() }",
    );
    let mut analysis = SemanticDb::default();
    let declarations = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = declarations.module(root).unwrap();
    let declaration = file
        .declarations()
        .iter()
        .find(|d| d.name == "main")
        .unwrap();
    let DeclarationId::Definition(id) = &declaration.id else {
        panic!("function definition");
    };
    let owner = id.clone();
    let first_project = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let first = first_project
        .module_by_identity((id).module())
        .expect("selected module")
        .body(id, &Default::default())
        .unwrap()
        .unwrap();
    assert!(first.diagnostics().is_empty());
    sources
        .set(
            "mem://exports",
            "pub use pkg::library::{flag as selected, number as spare};".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let incremental_project = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let incremental = incremental_project
        .module_by_identity((id).module())
        .expect("selected module")
        .body(id, &Default::default())
        .unwrap()
        .unwrap();
    let mut fresh_database = SemanticDb::default();
    let fresh_declarations = fresh_database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let fresh_owner = fresh_declarations
        .module(root)
        .unwrap()
        .declarations()
        .canonical_source_name(&owner)
        .unwrap();
    let fresh_project = fresh_database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let fresh = fresh_project
        .module_by_identity((fresh_owner).module())
        .expect("selected module")
        .body(fresh_owner, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(incremental.diagnostics(), fresh.diagnostics());
    assert!(
        incremental
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ReturnTypeMismatch { .. }))
    );
    assert!(first.diagnostics().is_empty());
}
