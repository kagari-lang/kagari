use crate::{AnalyzerQueries, file::FileQueries, query_tests::with_foundation};
use kagari_base::{identity::*, span::Span};
use kagari_hir::imports::*;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::*,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_types::{names::NameNamespace, ty::Ty};
use std::sync::Arc;

fn identity(name: &str) -> ModuleIdentity {
    ModuleIdentity::new("pkg", name.split("::")).unwrap()
}

pub(super) fn insert(db: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    db.bind_module(&path, identity(name)).unwrap();
    db.set(&path, text.into(), SourceLayer::Base).unwrap()
}

pub(super) fn analyze(db: &SourceDatabase) -> ProjectView {
    SemanticDb::default()
        .snapshot(with_foundation(db.snapshot()), &Default::default())
        .unwrap()
}

#[test]
fn inline_module_queries_use_physical_offsets_and_stable_child_identity() {
    let mut db = SourceDatabase::default();
    let text = "// 中文😀\r\nmod child {
    use super::*; pub fn value() -> i32 { 42 } pub fn call() -> i32 { value() }
    mod nested { fn inner() {} } }
    fn call_child() -> i32 { child::call() }";
    let root = insert(&mut db, "root", text);
    let mut analysis = SemanticDb::default();
    let first = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    let child = identity("root::child");
    let child_id = first.module_graph().node(&child).unwrap().file;
    let header = text.find("child").unwrap();
    assert_eq!(
        first
            .queries()
            .definition_location(root, text.find("child::").unwrap(), &Default::default())
            .unwrap(),
        first
            .source(root)
            .unwrap()
            .span(Span::new(header, header + "child".len()))
    );
    let nested = first
        .queries()
        .analysis_at(root, text.find("inner").unwrap())
        .unwrap();
    assert_eq!(*nested.identity(), identity("root::child::nested"));
    let reference = text.rfind("value()").unwrap();
    let target = first
        .queries()
        .definition_at(root, reference, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(target.source_location().unwrap().file, root);
    assert_eq!(
        target.source_location().unwrap().range.start,
        text.find("value()").unwrap()
    );
    // An embedder can supply just a child extent. Its origin still names the
    // parent file, but no cursor can enter that absent parent module.
    let range = first
        .module(child_id)
        .unwrap()
        .source()
        .inline_range()
        .unwrap();
    let supplied = SourceFile::inline_module(
        first.module(root).unwrap().source(),
        "child",
        child_id,
        range,
    )
    .unwrap();
    let isolated = SemanticDb::default()
        .snapshot(
            SourceSnapshot::single_file(Arc::new(supplied)),
            &Default::default(),
        )
        .unwrap();
    assert!(isolated.queries().analysis_at(root, 0).is_none());
    assert_eq!(
        isolated
            .queries()
            .analysis_at(child_id, reference)
            .unwrap()
            .source()
            .id(),
        child_id
    );
    db.set("mem://root", text.replace("42", "41"), SourceLayer::Overlay)
        .unwrap();
    let second = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert_eq!(second.module_graph().node(&child).unwrap().file, child_id);
    assert_eq!(
        first.module(child_id).unwrap().source().text().find("42"),
        text.find("42")
    );
    assert_eq!(
        second.module(child_id).unwrap().source().text().find("41"),
        text.find("42")
    );
}

#[test]
fn unresolved_module_headers_never_jump_to_themselves_or_a_namesake() {
    let mut db = SourceDatabase::default();
    let text = "use pkg::other::*; mod missing; mod duplicate; mod duplicate;";
    let root = insert(&mut db, "root", text);
    insert(&mut db, "other", "pub mod missing;");
    insert(&mut db, "other::missing", "");
    insert(&mut db, "root::duplicate", "");
    let view = analyze(&db);
    let queries = view.queries();
    for (start, _) in text.match_indices("mod ") {
        let offset = start + "mod ".len();
        assert!(
            queries
                .definition_at(root, offset, &Default::default())
                .unwrap()
                .is_some()
        );
        assert_eq!(
            queries
                .definition_location(root, offset, &Default::default())
                .unwrap(),
            None
        );
    }
}

#[test]
fn cycles_are_reachable_without_invalidating_dependents() {
    let mut db = SourceDatabase::default();
    let a = insert(&mut db, "a", "use pkg::b; fn good() -> i32 { 42 }");
    insert(&mut db, "b", "use pkg::a;");
    let caller = insert(&mut db, "caller", "use pkg::a;");
    let snapshot = analyze(&db);
    let graph = snapshot.module_graph();
    assert_eq!(
        graph
            .reachable_order(&identity("caller"), &Default::default())
            .unwrap(),
        ["a", "b", "caller"].map(identity)
    );
    assert!(
        snapshot
            .module(caller)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let diagnostics = snapshot
        .module(a)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(diagnostics.is_empty());
    assert_eq!(
        FileQueries::new(snapshot.module(a).unwrap(), &Default::default())
            .unwrap()
            .type_at("use pkg::b; fn good() -> i32 { ".len()),
        Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
    );

    let mut seeded = SourceDatabase::default();
    insert(
        &mut seeded,
        "a",
        "pub fn value() -> i32 { 42 } pub use pkg::b::*;",
    );
    insert(&mut seeded, "b", "pub use pkg::a::*;");
    let caller = insert(
        &mut seeded,
        "caller",
        "use pkg::b::value; fn main() -> i32 { value() }",
    );
    insert(&mut seeded, "dual_a", "pub use pkg::dual_b::Root as N;");
    insert(
        &mut seeded,
        "dual_b",
        "pub use pkg::a as Root; pub use pkg::dual_a::N::value as Root;",
    );
    let dual_caller = insert(
        &mut seeded,
        "dual_caller",
        "use pkg::dual_a::N; fn main() -> i32 { N() + N::value() }",
    );
    let solved = analyze(&seeded);
    solved.check_program(caller, &Default::default()).unwrap();
    let queries = solved.queries();
    let offset = "use pkg::dual_a::".len();
    let hits = queries
        .source_targets_at(dual_caller, offset, &Default::default())
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        queries
            .source_target_at(dual_caller, offset, &Default::default())
            .unwrap()
            .is_none()
    );
    let types = hits
        .iter()
        .find(|hit| hit.namespace == NameNamespace::Type)
        .unwrap();
    let values = hits
        .iter()
        .find(|hit| hit.namespace == NameNamespace::Value)
        .unwrap();
    assert!(
        matches!(&types.target, ResolvedTarget::Namespace(NamespaceId::Module(unit))
        if solved.module_graph().catalog.module_for_unit(unit).unwrap() == &identity("a"))
    );
    assert!(matches!(&values.target, ResolvedTarget::Source(source)
        if solved.module_graph().catalog.module_for_unit(&source.unit).unwrap() == &identity("a")
            && matches!(source.item, SourceItem::Function(_))));
    for hit in &hits {
        assert!(
            matches!(hit.via.first(), Some(BindingOrigin::NamedImport(id)) if id.unit.file == dual_caller)
        );
    }
    assert!(
        solved
            .check_program(dual_caller, &Default::default())
            .is_ok(),
        "{:?}",
        solved
            .module(dual_caller)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
}

#[test]
fn definition_queries_distinguish_modules_and_follow_source_facades() {
    let mut db = SourceDatabase::default();
    let left = insert(&mut db, "left", "pub fn same() -> i32 { 1 }");
    let right = insert(&mut db, "right", "pub fn same() -> i32 { 2 }");
    insert(&mut db, "facade", "pub use pkg::left::same as exported;");
    let text = "use pkg::left as l; use pkg::right as r; use pkg::facade::exported; fn query() { l::same(); r::same(); exported(); }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    let a = snapshot
        .queries()
        .definition_at(
            root,
            text.find("l::same()").unwrap() + "l::".len(),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    let b = snapshot
        .queries()
        .definition_at(
            root,
            text.find("r::same()").unwrap() + "r::".len(),
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(a.source_location().unwrap().file, left);
    assert_eq!(b.source_location().unwrap().file, right);
    assert_ne!(a.id, b.id);
    assert_eq!(
        snapshot
            .queries()
            .definition_at(root, text.rfind("exported()").unwrap(), &Default::default())
            .unwrap()
            .unwrap()
            .id,
        a.id
    );
    assert_eq!(
        snapshot
            .queries()
            .source_target_at(root, text.find("right as r").unwrap(), &Default::default())
            .unwrap()
            .unwrap()
            .target,
        ResolvedTarget::Namespace(NamespaceId::Module(
            snapshot
                .module(right)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .names
                .items
                .source_unit()
                .copied()
                .unwrap()
        ))
    );
}

#[test]
fn dependency_overlay_updates_import_locations_and_preserves_old_snapshot() {
    let mut db = SourceDatabase::default();
    let library = insert(&mut db, "library", "pub fn value() -> i32 { 1 }");
    let text = "use pkg::library::value; fn good() -> i32 { 42 }";
    let offset = text.find("value;").unwrap();
    let root = insert(&mut db, "root", text);
    let mut analysis = SemanticDb::default();
    let first = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    let old = first
        .queries()
        .definition_at(root, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(old.name, "value");
    let old_site = old.source_location().unwrap();
    assert_eq!(old_site.file, library);

    db.set(
        "mem://library",
        "pub fn value() -> i32 { 2 }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();
    let second = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();

    assert_eq!(
        first
            .queries()
            .definition_at(root, offset, &Default::default())
            .unwrap(),
        Some(old)
    );
    let new = second
        .queries()
        .definition_at(root, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(new.name, "value");
    let new_site = new.source_location().unwrap();
    assert_eq!(new_site.file, library);
    assert_eq!(
        new_site.revision,
        second.source(library).unwrap().revision()
    );
    assert_ne!(new_site.revision, old_site.revision);
    db.set(
        "mem://library",
        "fn value() -> i32 { 2 }".into(),
        SourceLayer::Overlay,
    )
    .unwrap();
    let private = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(
        private
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ImportNotPublic { .. }))
    );
    assert!(matches!(
        private
            .module_graph()
            .reachable_order(&identity("root"), &Default::default()),
        Err(ModuleOrderError::InvalidImports(_))
    ));
    db.close_overlay("mem://library").unwrap();
    let restored = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(
        restored
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn adding_and_removing_an_overlay_module_reanalyzes_unchanged_importers() {
    let mut db = SourceDatabase::default();
    let text = "use pkg::editor::value; fn good() -> i32 { 42 }";
    let root = insert(&mut db, "root", text);
    let mut analysis = SemanticDb::default();
    let missing = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(
        !missing
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    db.bind_module("mem://editor", identity("editor")).unwrap();
    let editor = db
        .set(
            "mem://editor",
            "pub fn value() -> i32 { 1 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let supplied = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(
        supplied
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let offset = text.find("value;").unwrap();
    assert_eq!(
        supplied
            .queries()
            .definition_at(root, offset, &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        editor
    );
    assert_eq!(
        missing.module(root).unwrap().source().revision(),
        supplied.module(root).unwrap().source().revision()
    );

    db.close_overlay("mem://editor").unwrap();
    let removed = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(removed.module(editor).is_none());
    assert!(
        removed
            .queries()
            .definition_at(root, offset, &Default::default())
            .unwrap()
            .is_none()
    );
    assert!(
        !removed
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(
        supplied
            .queries()
            .definition_at(root, offset, &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        editor
    );
}

#[test]
fn associated_methods_respect_owner_visibility_and_type_aliases() {
    let mut sources = SourceDatabase::default();
    let library = insert(
        &mut sources,
        "library",
        "struct Hidden {} impl Hidden { pub fn make() -> Hidden { Hidden {} } } pub struct Visible {} impl Visible { pub fn make() -> Visible { Visible {} } fn secret() -> i32 { 0 } }",
    );
    let valid = insert(
        &mut sources,
        "valid",
        "use pkg::library::Visible as Item; fn main() -> Item { Item::make() }",
    );
    let invalid = insert(
        &mut sources,
        "invalid",
        "use pkg::library::Hidden::make; use pkg::library::Visible::secret;",
    );
    let snapshot = analyze(&sources);
    let analysis = snapshot.module(valid).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
    let offset = analysis.source().text().find("make()").unwrap();
    let declaration = snapshot
        .queries()
        .definition_at(valid, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(declaration.name, "make");
    assert_eq!(declaration.source_location().unwrap().file, library);
    let analysis = snapshot.module(invalid).unwrap();
    assert_eq!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .filter(|diagnostic| matches!(diagnostic.kind, DiagnosticKind::ImportNotPublic { .. }))
            .count(),
        2
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}

#[test]
fn deep_aliases_and_direct_leaves_share_declarations_without_child_bindings() {
    let mut db = SourceDatabase::default();
    insert(&mut db, "m", "pub mod nested;");
    let leaf = insert(
        &mut db,
        "m::nested",
        "pub fn value() -> i32 { 7 } pub const LIMIT: i32 = 9; pub struct Data {} pub enum Choice { One }",
    );
    insert(&mut db, "other", "pub mod nested;");
    let other = insert(&mut db, "other::nested", "pub fn value() -> i32 { 8 }");
    let text = "use pkg::m as a; use pkg::m as b; use pkg::m::nested::value as v; use pkg::other as c; fn main() -> i32 { a::nested::value() + b::nested::value() + v() + c::nested::value() }";
    let root = insert(&mut db, "root", text);
    let snapshot = analyze(&db);
    assert!(
        snapshot.check_program(root, &Default::default()).is_ok(),
        "{:?}",
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    let hits = [
        "a::nested::value()",
        "b::nested::value()",
        "v()",
        "c::nested::value()",
    ]
    .map(|path| {
        snapshot
            .queries()
            .source_target_at(
                root,
                text.rfind(path).unwrap() + path.len() - 3,
                &Default::default(),
            )
            .unwrap()
            .unwrap()
    });
    assert_eq!(hits[0].target, hits[1].target);
    assert_eq!(hits[0].target, hits[2].target);
    assert_ne!(hits[0].via, hits[1].via);
    assert_ne!(hits[0].target, hits[3].target);
    assert_eq!(
        snapshot
            .queries()
            .definition_at(
                root,
                text.find("a::nested::value()").unwrap() + "a::nested::".len(),
                &Default::default(),
            )
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        leaf
    );
    assert_eq!(
        snapshot
            .queries()
            .definition_at(
                root,
                text.find("c::nested::value()").unwrap() + "c::nested::".len(),
                &Default::default(),
            )
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        other
    );
    assert!(
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .names
            .items
            .lookup("nested", NameNamespace::Type)
            .is_none()
    );
    let missing = insert(
        &mut db,
        "missing",
        "use pkg::m; fn bad() -> i32 { nested::value() }",
    );
    let snapshot = analyze(&db);
    assert!(
        snapshot
            .module(missing)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::UnknownName { .. }))
    );
}
