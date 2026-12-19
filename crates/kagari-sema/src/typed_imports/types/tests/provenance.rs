use crate::{
    db::SemanticDb, declarations::DeclarationId, tests::insert_import_test_source as insert,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::names::NameNamespace;

#[test]
fn inherited_trait_surfaces_follow_edits_without_becoming_explicit_imports() {
    let mut sources = SourceDatabase::default();
    // The descendant facade can name Parent, but root can reach it only through inheritance.
    let parent_text = "pub mod facade; trait Parent { type Item; fn read(self) -> i32; }";
    let parent = insert(&mut sources, "parent", parent_text);
    let facade = insert(
        &mut sources,
        "parent::facade",
        "use pkg::parent::Parent; pub trait Child: Parent {}",
    );
    let root = insert(
        &mut sources,
        "root",
        "use pkg::parent::facade::Child; fn keep<T: Child>(x: T) -> T { x }",
    );
    let mut database = SemanticDb::default();
    let old = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    for file in [parent, facade, root] {
        assert!(
            old.module(file)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty(),
            "{:?}",
            old.module(file)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
        );
    }
    let old_root = old.module(root).unwrap();
    let old_types = old_root
        .signature_declarations(&Default::default())
        .unwrap()
        .imported_types();
    let child = old
        .module(facade)
        .unwrap()
        .declarations()
        .iter()
        .find(|declaration| declaration.name == "Child")
        .unwrap();
    let DeclarationId::Definition(child_id) = &child.id else {
        panic!("expected named child trait");
    };
    let old_child = old_types.by_declaration(child_id).unwrap();
    let [supertrait] = old_child.supertraits.as_slice() else {
        panic!("Child must inherit Parent");
    };
    let parent_id = &supertrait.declaration;
    let old_parent = old_types.by_declaration(parent_id).unwrap();
    let declarations = old_root
        .signature_declarations(&Default::default())
        .unwrap();
    assert_eq!(old_parent.id.unit.file, parent);
    assert_eq!(old_parent.declaration.name, "Parent");
    assert_eq!(
        declarations.resolve_definition(parent_id, NameNamespace::Type, &Default::default()),
        Ok(None)
    );
    assert_eq!(old_parent.trait_methods[0].name, "read");
    assert_eq!(old_parent.associated_types, ["Item"]);

    sources
        .set(
            "mem://parent",
            parent_text.replace("type Item;", "type Item; type Detail;"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let current = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    for file in [parent, facade, root] {
        assert!(
            current
                .module(file)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty(),
            "{:?}",
            current
                .module(file)
                .unwrap()
                .signature_diagnostics(&Default::default())
                .unwrap()
        );
    }
    for file in [facade, root] {
        let before = old.module(file).unwrap().source();
        let after = current.module(file).unwrap().source();
        assert_eq!(before.text(), after.text());
        assert_eq!(before.revision(), after.revision());
    }
    let current_root = current.module(root).unwrap();
    let current_types = current_root
        .signature_declarations(&Default::default())
        .unwrap()
        .imported_types();
    let current_parent = current_types.by_declaration(parent_id).unwrap();
    let declarations = current_root
        .signature_declarations(&Default::default())
        .unwrap();
    assert_eq!(
        declarations.resolve_definition(parent_id, NameNamespace::Type, &Default::default()),
        Ok(None)
    );
    let child = current_types.by_declaration(child_id).unwrap();
    let [supertrait] = child.supertraits.as_slice() else {
        panic!("Child must still inherit Parent");
    };
    assert_eq!(supertrait.declaration, *parent_id);
    assert_eq!(current_parent.associated_types, ["Item", "Detail"]);
    assert_eq!(old_parent.associated_types, ["Item"]);
    assert_eq!(old_parent.trait_methods, current_parent.trait_methods);
    assert_ne!(old_parent.id.unit.arena, current_parent.id.unit.arena);
    for (snapshot, surface) in [(&old, old_parent), (&current, current_parent)] {
        let source = snapshot.module(parent).unwrap().source();
        let location = surface.declaration.source_location().unwrap();
        assert_eq!(location.file, parent);
        assert_eq!(location.revision, source.revision());
        assert_eq!(
            &source.text()[location.range.start..location.range.end],
            "Parent"
        );
    }
}
