use super::*;
use crate::{
    db::SemanticDb,
    tests::{insert_import_test_source, with_foundation_sources},
};
use kagari_hir::imports::ModuleOrderError;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use std::ptr;

#[test]
fn new_import_competitor_rechecks_the_untouched_client() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::left::*; use pkg::right::*; fn read() -> i32 { select() }",
    );
    let provider = "pub fn select() -> i32 { 1 }";
    insert_import_test_source(&mut sources, "seed", provider);
    let glob = "pub use pkg::seed::*;";
    insert_import_test_source(&mut sources, "left", glob);
    insert_import_test_source(&mut sources, "right", "");
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    let retained = old.source_reuse();
    let next = |sources: &SourceDatabase| {
        retained
            .snapshot(&mut SemanticDb::default(), sources.snapshot(), &cancel)
            .unwrap()
    };
    sources
        .set("mem://right", provider.into(), SourceLayer::Overlay)
        .unwrap();
    let conflict = next(&sources);
    let Err(ProgramCheckError::Graph(ModuleOrderError::InvalidImports(module))) =
        conflict.check_update(root, &baseline, &cancel)
    else {
        panic!("conflicting glob imports must fail before body checking");
    };
    let node = conflict.module_graph().node(&module).unwrap();
    assert_eq!(node.file, root);
    assert!(
        node.imports
            .diagnostics
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::DuplicateImport { name } if name=="select"))
    );
    sources.close_overlay("mem://right").unwrap();
    sources
        .set(
            "mem://left",
            format!("{glob} pub fn select() -> bool {{ true }}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let shadow = next(&sources);
    assert!(ptr::eq(
        shadow.module(root).unwrap().lowered(),
        baseline.root().lowered.as_ref()
    ));
    let error = shadow.check_update(root, &baseline, &cancel).unwrap_err();
    let ProgramCheckError::Diagnostics(errors) = error else {
        panic!("{error:?}")
    };
    assert!(errors.iter().any(|e| e.file==root && matches!(&e.diagnostic.kind, DiagnosticKind::ReturnTypeMismatch {function_name,expected,found} if function_name=="read" && expected=="i32" && found=="bool")),"{errors:?}");
}

#[test]
fn anonymous_trait_import_only_rechecks_implicit_calls() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let initial = include_str!("../../../tests/fixtures/analysis/method-scope.kgr");
    let root = insert_import_test_source(&mut sources, "app", initial);
    insert_import_test_source(
        &mut sources,
        "types",
        include_str!("../../../tests/fixtures/analysis/method-scope-types.kgr"),
    );
    let old = db
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    sources
        .set(
            "mem://app",
            initial.replace("Factory as _", "Other as _"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = old
        .source_reuse()
        .snapshot(
            &mut db,
            with_foundation_sources(sources.snapshot()),
            &cancel,
        )
        .unwrap();
    let (_, changes) = next.check_update(root, &baseline, &cancel).unwrap();
    let selected = changes
        .changed
        .iter()
        .map(|id| id.name().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(selected, ["imported"]);
}

#[test]
fn qualified_constant_edits_reach_only_affected_users() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::provider; pub use pkg::other; fn read() -> i32 { provider::N } static val SAVED: i32 = provider::N;",
    );
    insert_import_test_source(&mut sources, "utils", "pub fn helper() {}");
    let initial = "const SEED: i32 = 1; const MID: i32 = SEED; pub(crate) const N: i32 = MID; const UNTOUCHED: i32 = 8; fn keep() -> i32 { UNTOUCHED }";
    let revised = initial.replace("= 1", "= 2");
    insert_import_test_source(&mut sources, "provider", initial);
    let other = insert_import_test_source(
        &mut sources,
        "other",
        "pub use pkg::utils::helper; const N: i32 = 3; pub fn read() -> i32 { N }",
    );
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    sources
        .set("mem://provider", revised.clone(), SourceLayer::Overlay)
        .unwrap();
    let value_edit = old
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let (edited, delta) = value_edit.check_update(root, &baseline, &cancel).unwrap();
    let mut affected = delta
        .changed
        .iter()
        .map(|id| id.name().unwrap())
        .collect::<Vec<_>>();
    affected.sort_unstable();
    assert_eq!(affected, ["MID", "N", "SAVED", "SEED", "read"]);
    // The consumer needs new values, but the same arena and header inputs
    // still own both its written and normalized callable signatures.
    let before = baseline.root();
    let after = edited.root();
    assert!(Arc::ptr_eq(
        &before.declarations.authored().unwrap(),
        &after.declarations.authored().unwrap()
    ));
    // The source unit denotes the consumer's lowering. Its binding to
    // the replaced provider must still move to the new catalog.
    assert!(!Arc::ptr_eq(&before.names.items, &after.names.items));
    assert_eq!(
        before.names.items.source_unit(),
        after.names.items.source_unit()
    );
    assert!(Arc::ptr_eq(&before.signatures, &after.signatures));
    assert!(Arc::ptr_eq(
        &before.typed.signatures,
        &after.typed.signatures
    ));
    assert!(!Arc::ptr_eq(
        &before.typed.body_hashes,
        &after.typed.body_hashes
    ));
    sources
        .set(
            "mem://provider",
            format!("{revised} pub fn added() -> i32 {{ N }}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = old
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let (checked, changes) = next.check_update(root, &baseline, &cancel).unwrap();
    // The value namespace gained a function. Signatures in untouched
    // arenas remain valid even though constant consumers must run again.
    assert!(Arc::ptr_eq(
        &baseline.root().signatures,
        &checked.root().signatures
    ));
    let other = old.module(other).unwrap().source().module_identity();
    assert!(Arc::ptr_eq(
        &baseline.exports().namespaces()[other],
        &checked.exports().namespaces()[other],
    ));
    assert!(Arc::ptr_eq(
        &baseline.member(other).unwrap().typed.body_hashes,
        &checked.member(other).unwrap().typed.body_hashes
    ));
    let mut selected = changes
        .changed
        .iter()
        .filter(|id| id.module() == baseline.root().lowered.source.module_identity())
        .map(|id| id.name().unwrap())
        .collect::<Vec<_>>();
    selected.sort_unstable();
    assert_eq!(selected, ["SAVED", "read"]);
}

#[test]
fn adding_a_public_path_cannot_change_a_privately_reached_public_constant() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(&mut sources, "app", "use pkg::seed::N;");
    insert_import_test_source(&mut sources, "seed", "pub const N: i32 = 1;");
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    sources
        .set(
            "mem://app",
            "pub use pkg::seed::N;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    sources
        .set(
            "mem://seed",
            "pub const N: i32 = 2;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let error = next.check_update(root, &baseline, &cancel).unwrap_err();
    assert!(
        matches!(&error, ProgramCheckError::Update(message) if message.contains("changed constant contract")),
        "{error:?}"
    );
}

#[test]
fn freeze_binders_and_old_outer_types_but_admit_new_receivers() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let initial = "use pkg::other; trait Mark {} struct Old {} struct Original {} impl Mark for Original {} fn unused<T: Mark>(x:T)->T { x }";
    let root = insert_import_test_source(&mut sources, "owner", initial);
    insert_import_test_source(&mut sources, "other", "pub fn value() -> i32 { 1 }");
    let view = db
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let baseline = view.check_program(root, &cancel).unwrap();
    let mut update = |text: String| {
        sources
            .set("mem://owner", text, SourceLayer::Overlay)
            .unwrap();
        let next = view
            .source_reuse()
            .snapshot(
                &mut db,
                with_foundation_sources(sources.snapshot()),
                &cancel,
            )
            .unwrap();
        let (program, changes) = next.check_update(root, &baseline, &cancel)?;
        Ok((next, program, changes))
    };
    for (text, reason) in [
        (initial.replace(": Mark", ""), "changed installed"),
        (
            format!("{initial} impl Mark for Old {{}}"),
            "installed outer type",
        ),
    ] {
        let Err(ProgramCheckError::Update(error)) = update(text) else {
            panic!("missing source rejection for {reason}")
        };
        assert!(error.contains(reason), "{error}");
    }
    let (reordered, next, changes) = update(format!(
        "pub struct Fresh {{}} impl Mark for Fresh {{}} {initial}"
    ))
    .unwrap();
    let original = baseline.root().lowered.module.headers.impls[0].id;
    let moved = next.root().lowered.module.headers.impls[1].id;
    let identity = baseline
        .root()
        .declarations
        .impl_identity(original)
        .unwrap();
    assert_eq!(
        next.root().declarations.impl_identity(moved),
        Some(identity)
    );
    assert!(!changes.changed.contains(identity));
    assert!(
        changes
            .new_exports
            .iter()
            .any(|id| id.name() == Some("Fresh"))
    );
    assert!(!changes.changed.iter().any(|id| id.name() == Some("unused")));

    // The next edit reuses the owner's arena, whose source order now
    // differs from the installed occurrence order.
    sources
        .set(
            "mem://other",
            "pub fn value() -> i32 { 2 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let edited = reordered
        .source_reuse()
        .snapshot(
            &mut db,
            with_foundation_sources(sources.snapshot()),
            &cancel,
        )
        .unwrap();
    let (latest, changes) = edited.check_update(root, &next, &cancel).unwrap();
    assert!(Arc::ptr_eq(&next.root().lowered, &latest.root().lowered));
    assert_eq!(
        latest.root().declarations.impl_identity(moved),
        Some(identity)
    );
    assert_eq!(changes.changed.len(), 1);
    assert!(changes.changed.iter().any(|id| id.name() == Some("value")));
}

#[test]
fn positional_renames_recheck_unchanged_function_text() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let source = "pub fn choose(first:i32, last:i32) -> i32 { first }";
    let root = insert_import_test_source(&mut sources, "owner", source);
    let view = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = view.check_program(root, &cancel).unwrap();
    let mut update = |parameters: &str| {
        let text = source.replace("first:i32, last:i32", parameters);
        sources
            .set("mem://owner", text, SourceLayer::Overlay)
            .unwrap();
        db.snapshot(sources.snapshot(), &cancel)
            .unwrap()
            .check_update(root, &baseline, &cancel)
    };
    let (_, changes) = update("last:i32, first:i32").unwrap();
    assert_eq!(changes.changed.len(), 1);
    assert!(changes.changed.iter().any(|id| id.name() == Some("choose")));
    let Err(ProgramCheckError::Diagnostics(errors)) = update("other:i32, last:i32") else {
        panic!("the old parameter binding must be gone");
    };
    assert!(errors.iter().any(|e| e.file == root && matches!(&e.diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "first")), "{errors:?}");
}
