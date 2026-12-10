use super::DeclarationId;
use crate::{db::SemanticDb, tests::authored_sources};
use kagari_base::identity::DefinitionKind;
use kagari_source::source_database::SourceDatabase;
use kagari_types::names::NameNamespace;
use std::sync::Arc;

#[test]
fn portable_type_lookup_requires_a_source_visible_declaration() {
    let sources = authored_sources(
        &mut SourceDatabase::default(),
        [
            (
                "provider",
                "",
                include_str!("../../tests/fixtures/typeck/portable_type_access_provider.kgr"),
            ),
            (
                "app",
                "",
                include_str!("../../tests/fixtures/typeck/portable_type_access_client.kgr"),
            ),
        ],
        &[("app", "bridge", "provider")],
    );
    let client = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let cancel = Default::default();
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let file = snapshot.module(client).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let declarations = &file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .declarations;
    let signed = file.signature_declarations(&cancel).unwrap();
    let function = signed
        .top_level(
            file.source().module_identity(),
            DefinitionKind::Function,
            "identity",
        )
        .unwrap();
    let body = file.body(function, &cancel).unwrap().unwrap();
    for bound in [declarations, body.declarations()] {
        assert!(Arc::ptr_eq(&signed.module, &bound.module));
    }
    let imported = declarations.imported_types();
    let definitions = declarations;
    let hidden = snapshot
        .modules()
        .find(|file| {
            let module = file.source().module_identity();
            module.package().as_str() == "provider" && module.path_eq(&["hidden"])
        })
        .unwrap();
    let root = definitions
        .source_root(hidden.source().module_identity())
        .unwrap();
    let identity = |name| {
        definitions
            .member(root, DefinitionKind::Trait, name, 0)
            .unwrap()
    };
    let child = identity("Child");
    let parent = identity("Parent");

    let resolved = declarations
        .resolve_definition(child, NameNamespace::Type, &cancel)
        .unwrap()
        .expect("the public re-export authorizes the original definition");
    assert_eq!(
        imported.resolved(&resolved).unwrap().declaration.id,
        DeclarationId::Definition(child.clone())
    );
    assert!(
        imported.by_declaration(parent).is_some(),
        "checking retains the hidden supertrait surface"
    );
    assert_eq!(
        declarations.resolve_definition(parent, NameNamespace::Type, &cancel),
        Ok(None)
    );
}
