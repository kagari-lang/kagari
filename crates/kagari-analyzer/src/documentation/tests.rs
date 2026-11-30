use crate::AnalyzerQueries;
use crate::query_tests::native_fixture::function_module;
use crate::query_tests::{standard_documents, with_standard_sources};
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity, PackageId, metadata::DefinitionMetadata,
};
use kagari_hir::analysis::{AnalysisDatabase, core_source::packaged_modules};
use kagari_hir::{
    declarations::{DeclarationId, DeclarationOrigin},
    semantic::signatures::FunctionImplementation,
};
use kagari_source::source_database::{CapturedSource, SourceDatabase, SourceLayer};
use kagari_syntax::ast::borrow::AstNode;
use kagari_types::{
    language::{Protocol, identity as protocol_identity},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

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
        let syntax = file.syntax().unwrap();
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
            document.span(syntax.content_range().unwrap())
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
            assert_eq!(metadata.written_signature.as_deref(), Some(node.text()));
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
        assert!(
            metadata
                .written_signature
                .as_deref()
                .unwrap()
                .contains(needle)
        );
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
        old.written_signature.as_deref(),
        Some("fn value() -> Missing { unresolved }")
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
    let text = "/// Outer.\nfn same() {}\nmod nested {\n/// Inner.\nfn same() {}\n}\n";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("nested.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = AnalysisDatabase::default()
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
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
        assert!(docs.written_signature.as_deref().unwrap().contains(name));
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
fn native_view_locations_are_snapshot_owned_and_do_not_select_binding_identity() {
    let identity = ModuleIdentity {
        package: PackageId("demo".into()),
        path: vec![],
    };
    let module = function_module(
        identity.clone(),
        "echo",
        vec![("value", Ty::Builtin(BuiltinType::I32))],
        Ty::Builtin(BuiltinType::I32),
    );
    let mut records = module.records().clone();
    let echo_id = records
        .definition(DefinitionKind::Function, "echo", module.definitions())
        .unwrap();
    records
        .documentation
        .insert(echo_id, "Echo structured documentation.".into());
    records.module_documentation = "Demo structured module.".into();
    let module = Arc::new(
        DefinitionMetadata::checked(module.definitions().clone(), records, &Default::default())
            .unwrap(),
    );
    let mut sources = SourceDatabase::default();
    let text = "use demo::echo; fn main() -> i32 { echo(1) }";
    let root = sources
        .set("native-location.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let offset = text.rfind("echo(1)").unwrap();
    let mut database = AnalysisDatabase::default();
    database.set_native_modules(vec![module.clone()]);
    let structured = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let target = structured.queries().definition_at(root, offset).unwrap();
    let DeclarationId::Definition(declaration) = target.id else {
        panic!("registered definition")
    };
    assert_eq!(target.origin, DeclarationOrigin::Structured { declaration });
    assert!(target.source_location().is_none());
    let structured_docs = structured.queries().documentation_at(root, offset).unwrap();
    assert_eq!(structured_docs.declaration, *target);
    assert_eq!(
        structured_docs.documentation,
        "Echo structured documentation."
    );
    assert!(structured_docs.written_signature.is_none());
    let declaration_snapshot = structured.declaration_snapshot();
    let module_docs = declaration_snapshot
        .queries()
        .module_documentation(&identity)
        .unwrap();
    assert_eq!(module_docs.documentation, "Demo structured module.");
    assert!(module_docs.location.is_none());
    let provider = structured
        .files()
        .find(|file| file.source().module_identity() == &identity)
        .unwrap();
    assert!(provider.queries().definition_at(0).is_none());
    assert!(
        structured
            .queries()
            .analysis_at(provider.source().id(), 0)
            .is_none()
    );
    let path = sources.source_name("exports/renamed-provider.kgr").unwrap();
    let view = declaration_snapshot
        .render_native_document(&module, &Default::default())
        .unwrap();
    let mut editor = AnalysisDatabase::default();
    editor.set_import_environment(declaration_snapshot.import_environment().clone());
    let mut retained = Vec::new();
    let revised = view.text.replace("fn echo(", "fn  echo(");
    for text in [view.text, revised] {
        let input = sources
            .replace_generated(
                vec![CapturedSource {
                    key: path.clone(),
                    display_name: path.clone(),
                    module: identity.clone(),
                    text,
                }],
                &Default::default(),
            )
            .unwrap();
        let snapshot = editor.snapshot(input, &Default::default()).unwrap();
        let file = snapshot.file(root).unwrap();
        assert!(
            file.result().diagnostics().is_empty(),
            "{:?}",
            file.result().diagnostics()
        );
        snapshot.check_program(root, &Default::default()).unwrap();
        let target = file.queries().source_function_at(offset).unwrap();
        let FunctionImplementation::Native(_) = target.signature.implementation else {
            panic!("registered native entry")
        };
        let binding = target.declaration;
        assert_eq!(
            file.definitions().resolve(binding).unwrap().module(),
            &identity
        );
        let docs = snapshot.queries().documentation_at(root, offset).unwrap();
        assert_eq!(docs.documentation, structured_docs.documentation);
        assert_eq!(
            snapshot.queries().definition_at(root, offset),
            Some(&docs.declaration)
        );
        assert!(docs.written_signature.as_deref().unwrap().contains("echo"));
        retained.push((snapshot, docs));
    }
    let old = retained[0].1.declaration.source_location().unwrap();
    let new = retained[1].1.declaration.source_location().unwrap();
    assert_eq!(old.file, new.file);
    assert_ne!(old.revision, new.revision);
    assert_ne!(old.range, new.range);
    drop(database);
    assert_eq!(
        structured.queries().documentation_at(root, offset),
        Some(structured_docs)
    );
    for (snapshot, docs) in &retained {
        let location = docs.declaration.source_location().unwrap();
        let source = snapshot.source(location.file).unwrap();
        assert_eq!(source.name(), path);
        let range = source.local_range(location).unwrap();
        assert_eq!(&source.text()[range.start..range.end], "echo");
        assert_eq!(
            snapshot.queries().documentation_at(root, offset),
            Some(docs.clone())
        );
    }
}
