use super::*;
use crate::{
    program::ProgramCheckError,
    tests::{
        authored_sources,
        cancellation::{Checkpoint, checkpoint, on_checkpoint},
    },
    typeck::table::CallTarget,
};
use kagari_hir::imports::ResolvedTarget;
use kagari_source::{
    diagnostic::DiagnosticKind, package::PackageEnvironment, source_database::SourceDatabase,
};
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn checked_siblings_relink_without_retaining_a_catalog_or_rechecking_initializers() {
    let cancel = CancellationToken::default();
    let [lib, leaf, other, app] = ["lib", "leaf", "other", "app"].map(PackageId::new);
    let mut database = SourceDatabase::default();
    let original = authored_sources(
        &mut database,
        [
            (
                "lib",
                "",
                "use selected::value; pub fn read() -> i32 { value() }",
            ),
            (
                "leaf",
                "",
                "pub const BASE: i32 = 40 + 2; pub fn value() -> i32 { BASE }",
            ),
            ("other", "", "pub fn value() -> i64 { 42 }"),
        ],
        &[("lib", "selected", "leaf")],
    );
    let root = original
        .module(&ModuleIdentity::root(lib.clone()))
        .unwrap()
        .id();
    let old = SemanticDb::default()
        .snapshot(original.clone(), &cancel)
        .unwrap();
    let program = old.check_program(root, &cancel).unwrap();
    let target = |view: &ProjectView| {
        let ResolvedTarget::Source(target) = *view.module(root).unwrap().names().imports.directives
            [0]
        .resolution
        .target()
        .unwrap() else {
            panic!("bound function")
        };
        target
    };
    let before = target(&old);
    let catalog = Arc::downgrade(&old.module_graph().catalog);
    let typed = program.root().typed.body_hashes.clone();
    let captured = CheckedSupplier::capture(
        &program,
        [&lib, &leaf, &other],
        &old.source_reuse(),
        &cancel,
    )
    .unwrap();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[&lib].evidence.packages.len(), 2);
    assert!(!captured[&lib].evidence.packages.contains_key(&other));
    assert_eq!(
        captured[&lib]
            .documents()
            .map(|doc| doc.id())
            .collect::<Vec<_>>(),
        [root]
    );
    drop(program);
    drop(old);
    assert!(catalog.upgrade().is_none());

    let mut scopes = original.packages().scopes().clone();
    scopes.get_mut(&lib).unwrap().selection_fingerprint = Some([5; 32].into());
    scopes.insert(
        app.clone(),
        PackageScope {
            dependency_aliases: [
                ("api".into(), lib.clone()),
                ("numbers".into(), leaf.clone()),
            ]
            .into(),
            ..Default::default()
        },
    );
    let main = authored_sources(
        &mut database,
        [(
            "app",
            "",
            "fn main() -> i32 { api::read() + numbers::BASE }",
        )],
        &[],
    );
    let entry = main.files().next().unwrap().id();
    let current = main
        .with_packages(PackageEnvironment::new(scopes.clone()).unwrap())
        .include_files(original.files().cloned(), &cancel)
        .unwrap();
    let suppliers = captured.values().collect::<Vec<_>>();
    let mut db = SemanticDb::default();
    let interrupted = CancellationToken::default();
    let stop = interrupted.clone();
    on_checkpoint(Checkpoint::PublishSignatures, move || stop.cancel());
    assert!(matches!(
        db.snapshot_with_suppliers(current.clone(), &suppliers, None, &interrupted),
        Err(AnalysisError::Cancelled)
    ));
    let mut db = SemanticDb::default();
    let view = db
        .snapshot_with_suppliers(current.clone(), &suppliers, None, &cancel)
        .unwrap()
        .into_edit_base(&cancel)
        .unwrap();
    assert!(view.supplier_reused(&lib) && view.supplier_reused(&leaf));
    assert_eq!(db.source_cache_stats().lowerings, 2);
    let evaluated = Arc::new(AtomicBool::new(false));
    let hit = evaluated.clone();
    on_checkpoint(Checkpoint::Constants, move || {
        hit.store(true, Ordering::Relaxed)
    });
    // A partial query reads the bound supplier's constant without
    // selecting the supplier as a local analysis target.
    view.analyze_modules([entry], &cancel).unwrap();
    let current_program = view.check_program(entry, &cancel).unwrap();
    assert!(!evaluated.load(Ordering::Relaxed));
    checkpoint(Checkpoint::Constants);
    assert!(current_program.source_function(&before).is_none());
    let after = target(&view);
    assert!(current_program.source_function(&after).is_some());
    let reader = current_program
        .member(&ModuleIdentity::root(lib.clone()))
        .unwrap();
    assert!(Arc::ptr_eq(&typed, &reader.typed.body_hashes));
    let call = reader
        .lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| reader.typed.type_table().call_resolution(id))
        .unwrap();
    let CallTarget::SourceFunction(id) = call.target else {
        panic!("source call")
    };
    assert_eq!(id.module().package(), &leaf);
    assert!(current_program.function_definition(&id).is_some());

    // Rebinding the supplier's alias invalidates just that package.
    scopes
        .get_mut(&lib)
        .unwrap()
        .dependency_aliases
        .insert("selected".into(), other);
    let changed = current
        .clone()
        .with_packages(PackageEnvironment::new(scopes).unwrap());
    let view = db
        .snapshot_with_suppliers(changed, &suppliers, None, &cancel)
        .unwrap();
    assert!(!view.supplier_reused(&lib) && view.supplier_reused(&leaf));
    let Err(ProgramCheckError::Diagnostics(errors)) = view.check_program(entry, &cancel) else {
        panic!("changed result was accepted")
    };
    assert!(errors.iter().any(|error| error.file == root && matches!(&error.diagnostic.kind,DiagnosticKind::ReturnTypeMismatch{function_name,expected,found} if function_name=="read" && expected=="i32" && found=="i64")));

    let mut changed = current.packages().scopes().clone();
    changed.get_mut(&leaf).unwrap().selection_fingerprint = Some([7; 32].into());
    let changed = current.with_packages(PackageEnvironment::new(changed).unwrap());
    let view = db
        .snapshot_with_suppliers(changed, &suppliers, None, &cancel)
        .unwrap();
    assert!(!view.supplier_reused(&lib) && !view.supplier_reused(&leaf));
}

#[test]
fn changed_provider_invalidates_an_unchanged_caller_when_an_impl_becomes_visible() {
    let cancel = CancellationToken::default();
    let [lib, leaf] = ["lib", "leaf"].map(PackageId::new);
    let mut sources = SourceDatabase::default();
    let original = authored_sources(
        &mut sources,
        [
            (
                "lib",
                "",
                "use selected::*; pub fn make() -> Player { Player::make() }",
            ),
            (
                "leaf",
                "",
                "pub struct Player {} pub trait Factory { fn make() -> Self; } impl Factory for Player { fn make() -> Self { Player {} } }",
            ),
        ],
        &[("lib", "selected", "leaf")],
    );
    let id = original
        .module(&ModuleIdentity::root(lib.clone()))
        .unwrap()
        .id();
    let provider = Arc::downgrade(original.module(&ModuleIdentity::root(leaf)).unwrap());
    let packages = original.packages().clone();
    let old = SemanticDb::default().snapshot(original, &cancel).unwrap();
    let program = old.check_program(id, &cancel).unwrap();
    let captured =
        CheckedSupplier::capture(&program, [&lib], &old.source_reuse(), &cancel).unwrap();
    let library = &captured[&lib];
    drop(program);
    drop(old);
    drop(sources);
    assert!(provider.upgrade().is_none());

    let next = authored_sources(
        &mut SourceDatabase::default(),
        [(
            "leaf",
            "",
            include_str!("../../../tests/fixtures/analysis/method-scope-types.kgr"),
        )],
        &[],
    )
    .with_packages(packages)
    .include_files(library.documents().cloned(), &cancel)
    .unwrap();
    let mut db = SemanticDb::default();
    let view = db
        .snapshot_with_suppliers(next.clone(), &[library], None, &cancel)
        .unwrap();
    assert!(!view.supplier_reused(&lib));
    assert_eq!(db.source_cache_stats().lowerings, 1);
    let check = |view: &ProjectView| {
        let Err(ProgramCheckError::Diagnostics(errors)) = view.check_program(id, &cancel) else {
            panic!("expected a method conflict")
        };
        errors
            .into_iter()
            .map(|error| (error.file, error.diagnostic.kind))
            .collect::<Vec<_>>()
    };
    let errors = check(&view);
    assert!(
        errors.iter().any(|(file, kind)| *file == id
            && matches!(kind, DiagnosticKind::AmbiguousMethod{name} if name == "make")),
        "{errors:?}"
    );
    assert_eq!(
        errors,
        check(&SemanticDb::default().snapshot(next, &cancel).unwrap())
    );
}
