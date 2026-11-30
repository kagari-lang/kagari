use crate::AnalyzerQueries;
use crate::query_tests::{
    definition_path, fixture_module, project_packages, set_fixture, standard_documents,
    with_standard_sources,
};
use kagari_common::{identity::DefinitionKind, span::Span};
use kagari_hir::{
    analysis::AnalysisDatabase,
    declarations::{DeclarationId, DeclarationOrigin},
    semantic::signatures::FunctionImplementation,
};
use kagari_package::library::packaged_modules;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_syntax::ast::borrow::AstNode;
use kagari_types::language::{Protocol, identity as protocol_identity};
use std::collections::{HashMap, HashSet};

#[test]
fn authored_standard_inventory_preserves_every_named_source_site() {
    let documents = standard_documents();
    let source = with_standard_sources(SourceDatabase::default().snapshot());
    let snapshot = AnalysisDatabase::default()
        .declarations(source.clone(), &Default::default())
        .unwrap();
    let independent = AnalysisDatabase::default()
        .declarations(source, &Default::default())
        .unwrap();
    assert_eq!(
        snapshot.files().count(),
        documents.len() + packaged_modules().len()
    );
    let mut identities = HashSet::new();
    for document in documents {
        let file = snapshot.file(document.id()).unwrap();
        let syntax = file.syntax();
        assert_eq!(file.source().text(), document.text());
        assert!(
            file.diagnostics().is_empty(),
            "{}: {:?}",
            document.name(),
            file.diagnostics()
        );
        let module_doc = snapshot
            .queries()
            .module_documentation(document.module_identity())
            .unwrap();
        assert_eq!(
            module_doc.location,
            document.span(syntax.content_range().unwrap()).unwrap()
        );
        assert_eq!(module_doc.documentation, syntax.module_documentation());

        let sites: HashMap<_, _> = file
            .declarations()
            .iter()
            .filter_map(|declaration| {
                let range = declaration.source_location()?.range;
                Some(((range.start, range.end), declaration))
            })
            .collect();
        let other = independent.file(document.id()).unwrap();
        for node in syntax.descendants() {
            let Some(name) = node.declaration_name() else {
                continue;
            };
            let range = name.body_span();
            let declaration = sites.get(&(range.start, range.end)).unwrap_or_else(|| {
                panic!(
                    "missing named declaration in {}: {}",
                    document.name(),
                    node.text()
                )
            });
            assert_eq!(declaration.source_location(), document.span(range));
            assert_eq!(declaration.name, document.text()[range.start..range.end]);
            assert!(identities.insert(declaration.id.clone()));
            let metadata = snapshot.queries().documentation(&declaration.id).unwrap();
            assert_eq!(metadata.declaration, **declaration);
            assert_eq!(metadata.documentation, node.documentation());
            assert_eq!(metadata.written_signature, node.text());
            assert!(
                independent
                    .queries()
                    .documentation(&declaration.id)
                    .is_none()
            );

            let DeclarationId::Definition(id) = declaration.id else {
                panic!("expected definition for {}", declaration.name);
            };
            let path = file
                .declarations()
                .definitions()
                .resolve(id)
                .unwrap()
                .to_path();
            let other_id = other.declarations().definitions().lookup(&path).unwrap();
            let other = independent
                .queries()
                .documentation(&DeclarationId::Definition(other_id))
                .unwrap();
            assert_ne!(other.declaration.id, declaration.id);
            assert_eq!(other.declaration.name, declaration.name);
            assert_eq!(
                other.declaration.source_location(),
                declaration.source_location()
            );
            assert_eq!(other.documentation, metadata.documentation);
            assert_eq!(other.written_signature, metadata.written_signature);
        }
    }
    assert!(!identities.is_empty());
    for kind in Protocol::ALL {
        let path = protocol_identity(kind);
        let owner = snapshot
            .files()
            .find(|file| file.source().module_identity() == &path.module)
            .unwrap();
        let id =
            DeclarationId::Definition(owner.declarations().definitions().lookup(&path).unwrap());
        let doc = snapshot.queries().documentation(&id).unwrap();
        assert_eq!(
            doc.declaration.source_location().unwrap().file,
            owner.source().id()
        );
        if packaged_modules()
            .iter()
            .any(|file| file.id() == owner.source().id())
        {
            assert!(!doc.documentation.is_empty());
            assert!(!identities.contains(&id));
        } else {
            assert!(identities.contains(&id));
        }
    }
}

#[test]
fn associated_type_declarations_keep_owner_identity_and_written_documentation() {
    let text = r#"
trait Items {
    /// Contract item.
    type Item;
}
struct Values {}
impl Items for Values {
    /// Implementation item.
    type Item = i32;
}
"#;
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("items.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = AnalysisDatabase::default()
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    let file = snapshot.file(id).unwrap();
    let mut identities = HashSet::new();
    for (needle, documentation, owner) in [
        (
            "Item;",
            "Contract item.",
            kagari_common::identity::DefinitionKind::Trait,
        ),
        (
            "Item =",
            "Implementation item.",
            kagari_common::identity::DefinitionKind::Impl,
        ),
    ] {
        let declaration = file
            .queries()
            .member_at(text.find(needle).unwrap())
            .unwrap();
        let DeclarationId::Definition(identity) = &declaration.id else {
            panic!("associated declaration identity")
        };
        let path = file
            .declarations()
            .definitions()
            .resolve(*identity)
            .unwrap()
            .to_path();
        assert_eq!(path.path[0].kind, owner);
        assert_eq!(
            path.path[1].kind,
            kagari_common::identity::DefinitionKind::AssociatedType
        );
        assert!(identities.insert(*identity));
        assert_eq!(file.declarations().get(&declaration.id), Some(declaration));
        let metadata = snapshot.queries().documentation(&declaration.id).unwrap();
        assert_eq!(metadata.documentation, documentation);
        assert!(metadata.written_signature.contains(needle));
    }
}

#[test]
fn documentation_uses_declaration_identity_and_survives_edits() {
    let original = "/// Original 文本.\r\n///\r\n/// ```kgr\r\n/// value()\r\n/// ```\r\nfn value() -> Missing { unresolved }\r\n";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("docs.kgr", original.into(), SourceLayer::Base)
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let first = database
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    let declaration = first
        .file(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|declaration| declaration.name == "value")
        .unwrap();
    let id = declaration.id.clone();
    let old = first.queries().documentation(&id).unwrap();
    assert_eq!(old.declaration, *declaration);
    assert_eq!(old.documentation, "Original 文本.\n\n```kgr\nvalue()\n```");
    assert_eq!(
        old.written_signature,
        "fn value() -> Missing { unresolved }"
    );
    assert!(first.file(file).unwrap().diagnostics().is_empty());
    sources
        .set(
            "docs.kgr",
            original.replace("Original 文本.", "Updated docs."),
            SourceLayer::Overlay,
        )
        .unwrap();
    let second = database
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    drop(database);
    assert_eq!(first.queries().documentation(&id).unwrap(), old);
    let updated = second.queries().documentation(&id).unwrap();
    assert!(updated.documentation.starts_with("Updated docs."));
    assert_ne!(
        updated.declaration.source_location().unwrap().revision,
        old.declaration.source_location().unwrap().revision
    );
}

#[test]
fn same_named_declarations_and_inline_modules_keep_their_own_documentation() {
    let text =
        "/// Outer.\nfn same() {}\nmod nested {\n//! Nested module.\n/// Inner.\nfn same() {}\n}\n";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("nested.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = AnalysisDatabase::default()
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    let physical = snapshot.file(file).unwrap().source();
    let mut nested = physical.module_identity().clone();
    nested.path.push("nested".into());
    let module_docs = snapshot.queries().module_documentation(&nested).unwrap();
    assert_eq!(module_docs.documentation, "Nested module.");
    let start = text.find("\n//! Nested module.").unwrap();
    let end = text.rfind('}').unwrap();
    assert_eq!(
        module_docs.location,
        physical.span(Span::new(start, end)).unwrap()
    );

    let mut docs = snapshot
        .files()
        .flat_map(|file| file.declarations().iter())
        .filter(|declaration| declaration.name == "same")
        .map(|declaration| snapshot.queries().documentation(&declaration.id).unwrap())
        .collect::<Vec<_>>();
    docs.sort_by_key(|doc| doc.declaration.source_location().unwrap().range.start);
    assert_eq!(docs.len(), 2);
    assert_eq!(docs[0].documentation, "Outer.");
    assert_eq!(docs[1].documentation, "Inner.");
    assert_ne!(docs[0].declaration.id, docs[1].declaration.id);
    assert!(
        docs.iter()
            .all(|doc| doc.declaration.source_location().unwrap().file == file)
    );
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn installed_native_docs_are_owned_by_the_snapshot() {
    let mut sources = SourceDatabase::default();
    let user = sources
        .set(
            "user.kgr",
            "/// User Option.\nstruct Option {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let snapshot = database
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    drop(database);
    for name in ["Vec", "Option", "Iterator"] {
        let file = snapshot
            .files()
            .find(|file| {
                file.source().module_identity()
                    == &if name == "Iterator" {
                        protocol_identity(Protocol::Iterator).module
                    } else {
                        kagari_stdlib::namespaces::type_owner(name)
                    }
            })
            .unwrap();
        let declaration = file
            .declarations()
            .iter()
            .find(|declaration| {
                declaration.name == name && matches!(declaration.id, DeclarationId::Definition(_))
            })
            .unwrap();
        let docs = snapshot.queries().documentation(&declaration.id).unwrap();
        assert_eq!(docs.declaration, *declaration);
        assert!(
            !docs.documentation.is_empty(),
            "missing docs for {name}: {docs:?}"
        );
        assert!(docs.written_signature.contains(name));
        assert_eq!(
            snapshot
                .source(declaration.source_location().unwrap().file)
                .unwrap()
                .span(declaration.source_location().unwrap().range),
            Some(docs.declaration.source_location().unwrap())
        );
    }
    let declaration = snapshot
        .file(user)
        .unwrap()
        .declarations()
        .iter()
        .find(|declaration| declaration.name == "Option")
        .unwrap();
    assert_eq!(
        snapshot
            .queries().documentation(&declaration.id)
            .unwrap()
            .documentation,
        "User Option."
    );
}
*/

#[test]
fn authored_native_docs_and_navigation_keep_snapshot_owned_locations() {
    const CLIENT: &str = include_str!("../../tests/fixtures/native-doc-client.kgr");
    const PROVIDER: &str = include_str!("../../tests/fixtures/native-doc-provider.kgr");
    const PATH: &str = "exports/renamed-provider.kgr";
    let identity = fixture_module("demo", &[]);
    let echo = definition_path(identity.clone(), &[(DefinitionKind::Function, "echo")]);
    let mut sources = SourceDatabase::default();
    let root = set_fixture(
        &mut sources,
        "native-location.kgr",
        fixture_module("pkg", &[]),
        CLIENT,
    );
    let provider = set_fixture(&mut sources, PATH, identity.clone(), PROVIDER);
    let path = sources.source_name(PATH).unwrap();
    let mut editor = AnalysisDatabase::default();
    let mut analyze = |sources: &SourceDatabase| {
        editor
            .snapshot(
                project_packages(sources.snapshot(), &[("pkg", "demo", "demo")]),
                &Default::default(),
            )
            .unwrap()
    };
    let old = analyze(&sources);
    let revised = PROVIDER.replace("pub native fn", "\npub native fn");
    sources
        .set(PATH, revised.clone(), SourceLayer::Overlay)
        .unwrap();
    let new = analyze(&sources);
    drop(editor);

    let offset = CLIENT.rfind("echo(1)").unwrap();
    let module_offset = CLIENT.find("demo::").unwrap();
    let [old_queries, new_queries] = [&old, &new].map(|snapshot| snapshot.queries());
    let [old_location, new_location] = [
        (&old, &old_queries, PROVIDER),
        (&new, &new_queries, &revised),
    ]
    .map(|(snapshot, queries, text)| {
        let file = snapshot.file(root).unwrap();
        assert!(
            file.result().diagnostics().is_empty(),
            "{:?}",
            file.result().diagnostics()
        );
        snapshot.check_program(root, &Default::default()).unwrap();
        assert!(queries.navigation.borrow().is_empty());
        let module_docs = queries
            .module_documentation_at(root, module_offset)
            .unwrap();
        assert_eq!(module_docs.module, identity);
        assert_eq!(module_docs.documentation, "Demo Native module.");
        let source = snapshot.source(provider).unwrap();
        assert_eq!(
            module_docs.location,
            source.span(Span::new(0, text.len())).unwrap()
        );
        {
            let indexes = queries.navigation.borrow();
            assert_eq!(indexes.len(), 1);
            assert!(std::ptr::eq(indexes[&root].analysis(), file.as_ref()));
        }

        let target = file.queries().source_function_at(offset).unwrap();
        assert_eq!(
            target.signature.implementation,
            FunctionImplementation::Native(Default::default())
        );
        assert_eq!(
            file.definitions()
                .resolve(target.declaration)
                .unwrap()
                .to_path(),
            echo
        );
        let docs = queries.documentation_at(root, offset).unwrap();
        assert_eq!(
            docs.declaration.id,
            DeclarationId::Definition(target.declaration)
        );
        assert_eq!(docs.documentation, "Echo Native documentation.");
        assert_eq!(queries.definition_at(root, offset), Some(&docs.declaration));
        assert_eq!(
            docs.written_signature,
            "pub native fn echo(value: i32) -> i32;"
        );
        assert_eq!(source.name(), path);
        assert_eq!(source.text(), text);
        let start = text.find("fn echo(").unwrap() + "fn ".len();
        let location = source.span(Span::new(start, start + "echo".len())).unwrap();
        assert_eq!(docs.declaration.origin, DeclarationOrigin::Source(location));
        assert_eq!(queries.documentation_at(root, offset), Some(docs));
        assert_eq!(queries.navigation.borrow().len(), 1);
        location
    });
    assert_eq!(old_location.file, new_location.file);
    assert_ne!(old_location.revision, new_location.revision);
    assert_ne!(old_location.range, new_location.range);
    assert!(
        old.source(provider)
            .unwrap()
            .local_range(new_location)
            .is_none()
    );
    assert!(
        new.source(provider)
            .unwrap()
            .local_range(old_location)
            .is_none()
    );
}
