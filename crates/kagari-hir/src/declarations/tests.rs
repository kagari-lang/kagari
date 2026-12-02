use crate::{analysis::AnalysisDatabase, declarations::DeclarationId, tests::authored_sources};
use kagari_common::identity::DefinitionKind;
use kagari_source::source_database::SourceDatabase;
use kagari_types::declaration::names::NameNamespace;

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
    let snapshot = AnalysisDatabase::default()
        .snapshot(sources, &cancel)
        .unwrap();
    let file = snapshot.file(client).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let declarations = &file.result().facts().declarations;
    let imported = declarations.imported_types();
    let definitions = declarations.definitions();
    let hidden = snapshot
        .files()
        .find(|file| {
            let module = file.source().module_identity();
            module.package().as_str() == "provider" && module.path_eq(&["hidden"])
        })
        .unwrap();
    let root = definitions
        .lookup_root(hidden.source().module_identity())
        .unwrap();
    let identity = |name| {
        definitions
            .lookup_child(root, DefinitionKind::Trait, name, 0)
            .unwrap()
    };
    let child = identity("Child");
    let parent = identity("Parent");

    let resolved = declarations
        .resolve_definition(child, NameNamespace::Type, &cancel)
        .unwrap()
        .expect("the public re-export authorizes the original definition");
    assert_eq!(
        imported.resolved(resolved).unwrap().declaration.id,
        DeclarationId::Definition(child)
    );
    assert!(
        imported.by_declaration(&parent).is_some(),
        "checking retains the hidden supertrait surface"
    );
    assert_eq!(
        declarations.resolve_definition(parent, NameNamespace::Type, &cancel),
        Ok(None)
    );
}
