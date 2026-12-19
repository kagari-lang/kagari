use crate::AnalyzerQueries;
use kagari_base::identity::definition::DefinitionId;
use kagari_sema::db::{BodyView, ProjectView, SemanticDb};
use kagari_sema::declarations::DeclarationId;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_source::{diagnostic::DiagnosticKind, identity::FileId};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn signature_navigation_uses_checked_type_targets_before_body_analysis() {
    let text = "// 中文 😀\r\nstruct Box<T> { val data: T }\r\nfn bad(x: Box<Missing>) {}\r\nfn good<T>(value: Box<T>) -> Box<T> { missing }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("signature-targets.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let signatures = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = signatures.module(id).unwrap();
    assert_eq!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .len(),
        1
    );

    assert!(
        signatures
            .queries()
            .signature_type_at(
                file,
                text.find("{ missing }").unwrap() + 2,
                &Default::default()
            )
            .unwrap()
            .is_none()
    );
    let good_annotation = text.find("Box<T>)").unwrap();
    assert!(matches!(
        (signatures
            .queries()
            .signature_type_at(file, good_annotation, &Default::default())
            .unwrap())
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));
    let bad_annotation = text.find("Box<Missing>").unwrap();
    let structure = signatures
        .queries()
        .signature_definition_at(file, bad_annotation, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(structure.name, "Box");
    assert_eq!(
        &text[structure.source_location().unwrap().range.start
            ..structure.source_location().unwrap().range.end],
        "Box"
    );
    assert!(
        signatures
            .queries()
            .signature_definition_at(file, bad_annotation + "Box".len(), &Default::default())
            .unwrap()
            .is_none()
    );
    assert!(
        signatures
            .queries()
            .signature_definition_at(file, text.find("Missing>").unwrap(), &Default::default())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        signatures
            .queries()
            .signature_definition_at(file, text.find("fn good").unwrap() + 3, &Default::default())
            .unwrap()
            .unwrap()
            .name,
        "good"
    );
    assert_eq!(
        signatures
            .queries()
            .signature_definition_at(
                file,
                text.find("Box<T>)").unwrap() + "Box<".len(),
                &Default::default()
            )
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .range
            .start,
        text.find("good<T>").unwrap() + "good<".len()
    );
    assert!(
        signatures
            .queries()
            .signature_definition_at(
                file,
                text.find("{ missing }").unwrap() + 2,
                &Default::default()
            )
            .unwrap()
            .is_none()
    );

    let full = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert_eq!(
        full.queries()
            .signature_definition_at(
                full.module(id).unwrap(),
                bad_annotation,
                &Default::default()
            )
            .unwrap(),
        Some(structure)
    );
}

#[test]
fn selected_queries_route_only_their_body_and_keep_incomplete_receivers() {
    let text = include_str!("../../tests/fixtures/selected-body.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("selected.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut database = SemanticDb::default();
    let declarations = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = declarations.module(id).unwrap();
    let member = declarations
        .queries()
        .declared_member_at(file, text.find("value: i32").unwrap())
        .unwrap();
    assert_eq!(member.name, "value");
    assert!(
        declarations
            .queries()
            .declared_member_at(file, text.find("missing").unwrap())
            .is_none()
    );
    let owner = |name: &str| {
        let declaration = file.declarations().iter().find(|d| d.name == name).unwrap();
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("function identity")
        };
        id
    };
    let good_project = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let good = good_project
        .module_by_identity((owner("good")).module())
        .expect("selected module")
        .body(owner("good"), &Default::default())
        .unwrap()
        .unwrap();
    let queries = good_project.queries();
    assert_eq!(
        queries.body_type_at(&good, text.rfind("answer").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert!(
        queries
            .body_type_at(&good, text.find("missing").unwrap())
            .is_none()
    );
    assert!(
        queries
            .body_type_at(&good, text.find("41").unwrap())
            .is_none()
    );
    let incomplete_project = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let incomplete = incomplete_project
        .module_by_identity((owner("incomplete")).module())
        .expect("selected module")
        .body(owner("incomplete"), &Default::default())
        .unwrap()
        .unwrap();
    let receiver = incomplete_project
        .queries()
        .body_member_receiver_type(&incomplete, text.rfind("value.").unwrap() + "value.".len())
        .unwrap();
    assert!(matches!((receiver).kind(), TyKind::Struct(_)));
    assert!(
        incomplete_project
            .queries()
            .body_member_receiver_type(&incomplete, text.find("answer").unwrap())
            .is_none()
    );
}

#[test]
fn assignment_member_receivers_survive_errors_and_snapshot_revisions() {
    for target in ["p.inner.value", "p.inner.missing", "p.inner."] {
        let text = format!(
            "struct Inner {{ var value: i32 }} struct Outer {{ val inner: Inner }} fn edit(p: Outer) {{ {target} = 1; }} fn good() -> i32 {{ 42 }}"
        );
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("place-member.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let mut db = SemanticDb::default();
        let edit = owner(&mut db, &sources, file, "edit");
        let original_project = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let original = query(&original_project, &edit);
        let offset = text.find(target).unwrap() + "p.inner.".len();
        let receiver = original_project
            .queries()
            .body_member_receiver_type(&original, offset)
            .expect("assignment receiver");
        assert!(
            matches!((receiver).kind(), TyKind::Struct(ty) if ty.declaration.name() == Some("Inner"))
        );
        let valid = target == "p.inner.value";
        assert_eq!(original.diagnostics().is_empty(), valid);
        sources
            .set(
                "place-member.kgr",
                format!("// moved 😀\r\n{text}"),
                SourceLayer::Overlay,
            )
            .unwrap();
        let moved_project = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let moved = query(&moved_project, &edit);

        assert_eq!(
            moved_project
                .queries()
                .body_member_receiver_type(&moved, offset + "// moved 😀\r\n".len()),
            Some(receiver.clone())
        );
        assert_eq!(
            original_project
                .queries()
                .body_member_receiver_type(&original, offset),
            Some(receiver)
        );
        let snapshot = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        assert_eq!(
            snapshot
                .queries()
                .module(file, &Default::default())
                .unwrap()
                .unwrap()
                .member_receiver_type(offset + "// moved 😀\r\n".len()),
            moved_project
                .queries()
                .body_member_receiver_type(&moved, offset + "// moved 😀\r\n".len())
        );
        assert_eq!(
            snapshot.check_program(file, &Default::default()).is_ok(),
            valid
        );
    }
}

#[test]
fn associated_definition_changes_refresh_selected_body_types_and_keep_old_snapshot() {
    let text = "trait Read { type Item; fn read(self) -> Self::Item; } struct N {} impl Read for N { type Item = i32; fn read(self) -> Self::Item { 42 } } fn read<R: Read>(r: R) -> R::Item { r.read() } fn main() -> i32 { read(N {}) }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("associated-edit.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let main = owner(&mut db, &sources, file, "main");
    let first_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let first = query(&first_project, &main);
    assert!(first.diagnostics().is_empty(), "{:?}", first.diagnostics());
    assert_eq!(
        first_project
            .queries()
            .body_type_at(&first, text.rfind("read(N").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    let edit = text
        .replace("type Item = i32", "type Item = bool")
        .replace("{ 42 }", "{ true }");
    sources
        .set("associated-edit.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let second_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let second = query(&second_project, &main);
    assert!(!second.diagnostics().is_empty());
    assert_eq!(
        second_project
            .queries()
            .body_type_at(&second, edit.rfind("read(N").unwrap()),
        Some(Ty::builtin(BuiltinType::Bool))
    );
    assert!(first.diagnostics().is_empty());
    let fresh_project = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let fresh = query(&fresh_project, &main);
    assert_eq!(second.diagnostics(), fresh.diagnostics());
    let call = edit.rfind("read(N").unwrap();
    assert_eq!(
        second_project.queries().body_type_at(&second, call),
        fresh_project.queries().body_type_at(&fresh, call)
    );
}

#[test]
fn selected_local_function_reconstructs_static_ancestry_without_checking_parent() {
    let mut sources = SourceDatabase::default();
    let text = "fn outer(hidden: i32) { val broken = missing; fn inner() -> i32 { helper() } fn helper() -> i32 { 42 } }";
    let file = sources
        .set("local.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let inner = owner(&mut db, &sources, file, "inner");
    let result_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = query(&result_project, &inner);
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    assert_eq!(
        result_project
            .queries()
            .body_type_at(&result, text.find("helper()").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    let visible = crate::scope::ScopeIndex::new(result.lowered(), result.names())
        .visible_bindings(text.find("helper()").unwrap());
    assert!(visible.iter().any(|binding| binding.name == "helper"));
    assert!(
        visible
            .iter()
            .all(|binding| binding.name != "hidden" && binding.name != "broken")
    );
    let use_offset = text.find("helper()").unwrap();
    let navigation = result_project
        .queries()
        .definition_at(file, use_offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(navigation.name, "helper");
    assert_eq!(
        navigation.origin.range.start,
        text.rfind("helper()").unwrap()
    );
    assert!(
        result_project
            .module(file)
            .unwrap()
            .checked_analysis()
            .is_none()
    );

    let complete = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        complete
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "missing"))
    );
}

fn owner(
    database: &mut SemanticDb,
    sources: &SourceDatabase,
    file: FileId,
    name: &str,
) -> DefinitionId {
    let declarations = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = declarations.module(file).unwrap();
    let declaration = file.declarations().iter().find(|d| d.name == name).unwrap();
    let DeclarationId::Definition(id) = &declaration.id else {
        panic!("function identity")
    };
    id.clone()
}

fn query<'a>(project: &'a ProjectView, owner: &DefinitionId) -> BodyView<'a> {
    project
        .module_by_identity(owner.module())
        .unwrap()
        .body(owner, &Default::default())
        .unwrap()
        .unwrap()
}
