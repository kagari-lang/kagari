//! Canonical declaration names do not carry source or binding authority.

use crate::{analysis::AnalysisDatabase, declarations::DeclarationId};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId};
use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]
fn old_snapshot_retains_declarations_and_its_own_bindings() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let mut db = AnalysisDatabase::default();
    let path = "snapshot-identity.kgr";
    let text = "fn read(value: i32) -> i32 { value }";
    let file = sources.set(path, text.into(), SourceLayer::Base).unwrap();
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let declaration = old.file(file).unwrap();
    let binding = declaration
        .declarations()
        .iter()
        .find(|site| matches!(site.id, DeclarationId::Binding(_)))
        .unwrap()
        .id
        .clone();
    let owner = DefinitionId::root(declaration.source().module_identity().clone())
        .unwrap()
        .child(DefinitionKind::Function, "read", 0)
        .unwrap();
    let read = DeclarationId::Definition(owner.clone());
    let retained = old.declaration(&read).unwrap().source_location().unwrap();
    let selected = AnalysisDatabase::default()
        .body(sources.snapshot(), &owner, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(selected.owner(), &owner);
    assert!(selected.declarations().get(&binding).is_none());

    sources
        .set(
            path,
            "fn added() {} fn read(value: i32) -> i32 { value + 1 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let newer = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let added = DeclarationId::Definition(
        owner
            .parent()
            .unwrap()
            .child(DefinitionKind::Function, "added", 0)
            .unwrap(),
    );
    assert!(old.declaration(&added).is_none());
    assert!(newer.declaration(&added).is_some());
    assert_eq!(old.file(file).unwrap().source().text(), text);
    assert_eq!(
        old.declaration(&read).unwrap().source_location(),
        Some(retained)
    );
    assert_ne!(
        newer.declaration(&read).unwrap().source_location(),
        Some(retained)
    );
    assert!(old.declaration(&binding).is_some());
    assert!(newer.declaration(&binding).is_none());
}
