//! Canonical declaration names do not carry source or binding authority.

use crate::{db::SemanticDb, declarations::DeclarationId};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]
fn old_snapshot_retains_declarations_and_its_own_bindings() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let path = "snapshot-identity.kgr";
    let text = "fn read(value: i32) -> i32 { value }";
    let file = sources.set(path, text.into(), SourceLayer::Base).unwrap();
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let declaration = old.module(file).unwrap();
    let binding = declaration
        .analyze(&cancel)
        .unwrap()
        .facts()
        .declarations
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
    let selected_project = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    let selected = selected_project
        .module(file)
        .unwrap()
        .body(&owner, &cancel)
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
    assert_eq!(old.module(file).unwrap().source().text(), text);
    assert_eq!(
        old.declaration(&read).unwrap().source_location(),
        Some(retained)
    );
    assert_ne!(
        newer.declaration(&read).unwrap().source_location(),
        Some(retained)
    );
    assert!(
        declaration
            .analyze(&cancel)
            .unwrap()
            .facts()
            .declarations
            .get(&binding)
            .is_some()
    );
    assert!(
        newer
            .module(file)
            .unwrap()
            .analyze(&cancel)
            .unwrap()
            .facts()
            .declarations
            .get(&binding)
            .is_none()
    );
}
