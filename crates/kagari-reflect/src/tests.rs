use crate::{Declarations, SelectionError};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::sync::Arc;

mod applications;
mod implementations;
mod inputs;
mod inventory;
mod signatures;

#[test]
fn raw_snapshots_reject_missing_or_ambiguous_child_owners() {
    let cancel = CancellationToken::default();
    for (text, expected, header) in [
        ("mod rows;", "rows", "mod rows;"),
        (
            "mod n { struct A; } mod n { struct B; }",
            "n",
            "mod n { struct A; }",
        ),
    ] {
        let input = Arc::new(SourceFile::new("root.kgr", text));
        let project = SemanticDb::default()
            .snapshot(SourceSnapshot::single_file(input.clone()), &cancel)
            .unwrap();
        let error = Declarations::for_package(&project, input.module_identity().package(), &cancel)
            .unwrap_err();
        assert!(matches!(error, SelectionError::Child { name, site }
            if name == expected && site.file == input.id()
            && &text[site.range.start..site.range.end] == header));
        assert!(project.signature_reuse().is_none());
    }
}

#[test]
fn incomplete_source_never_returns_a_partial_inventory() {
    let cancel = CancellationToken::default();
    let input = Arc::new(SourceFile::new(
        "incomplete.kgr",
        "struct Ready; struct Broken {",
    ));
    let project = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(input.clone()), &cancel)
        .unwrap();
    let error = Declarations::for_package(&project, input.module_identity().package(), &cancel)
        .unwrap_err();
    assert!(matches!(error, SelectionError::Syntax { file, .. } if file == "incomplete.kgr"));
    assert!(project.signature_reuse().is_none());
}

#[test]
fn selection_stays_before_signature_and_body_checks() {
    let cancel = CancellationToken::default();
    let input = Arc::new(SourceFile::new(
        "root.kgr",
        include_str!("../tests/fixtures/selection.kgr"),
    ));
    let sources = SourceSnapshot::single_file(input.clone());
    let project = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let package = input.module_identity().package();
    let declarations = Declarations::for_package(&project, package, &cancel).unwrap();
    let modules = declarations.modules().collect::<Vec<_>>();
    assert_eq!(modules.len(), 2);
    assert!(modules[0].identity().is_root());
    assert!(modules[1].identity().path_eq(&["nested"]));
    assert_eq!(modules[1].source().origin_id(), input.id());
    assert!(project.signature_reuse().is_none());
    assert!(project.modules().all(|m| m.checked_analysis().is_none()));

    cancel.cancel();
    assert!(matches!(
        Declarations::for_package(&project, package, &cancel),
        Err(SelectionError::Cancelled)
    ));
}
