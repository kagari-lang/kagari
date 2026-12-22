use super::*;
#[cfg(not(target_family = "wasm"))]
use crate::{
    analysis::error::AnalysisError,
    tests::{
        authored_sources,
        cancellation::{Checkpoint, on_checkpoint},
    },
};
use crate::{
    db::{ProjectView, SemanticDb},
    program::ProgramCheckError,
};
use kagari_base::identity::{ModuleIdentity, PackageId};
use kagari_source::{
    diagnostic::DiagnosticKind,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use std::collections::BTreeMap;
#[cfg(not(target_family = "wasm"))]
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    time::Duration,
};

const COMBAT: &str = "pub fn points() -> i32 { 19 + rules::bonus() }";
const LOOT: &str = "pub fn points() -> i32 { 21 + rules::bonus() }";
const SERVER: &str = "fn score() -> i32 { combat::points() + loot::points() }";

fn diamond(sources: &mut SourceDatabase, combat: &str, loot: &str, server: &str) -> SourceSnapshot {
    let mut packages = BTreeMap::new();
    let mut files = Vec::new();
    for (name, text, dependencies) in [
        ("rules", "pub fn bonus() -> i32 { 1 }", &[][..]),
        ("combat", combat, &["rules"]),
        ("loot", loot, &["rules"]),
        ("admin", "fn invalid() -> i32 { true }", &[]),
        ("server", server, &["combat", "loot", "admin"]),
    ] {
        let scope = PackageScope {
            dependency_aliases: dependencies
                .iter()
                .map(|&alias| (alias.to_owned(), PackageId::new(alias)))
                .collect(),
            ..Default::default()
        };
        packages.insert(PackageId::new(name), scope);
        let key = format!("mem://{name}.kgr");
        files.push(CapturedSource {
            display_name: key.clone(),
            key,
            text: text.into(),
            module: ModuleIdentity::root(name),
        });
    }
    sources
        .replace_captured(
            files,
            PackageEnvironment::new(packages).unwrap(),
            &CancellationToken::default(),
        )
        .unwrap()
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn prepared_supplier_and_consumer_can_run_together() {
    let snapshot = authored_sources(
        &mut SourceDatabase::default(),
        [("game", "", "use rules as _;"), ("rules", "", "")],
        &[("game", "rules", "rules")],
    );
    let cancel = CancellationToken::default();
    let view = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
    let graph = view.module_graph();
    let order = graph
        .reachable_order(&ModuleIdentity::root("game"), &cancel)
        .unwrap();
    let inputs = order
        .iter()
        .map(|id| (graph.node(id).unwrap().file, ()))
        .collect();
    let (release, wait) = sync_channel(1);
    let wait = Mutex::new(wait);
    let first = AtomicBool::new(true);
    let results = run(
        NonZeroUsize::new(2).unwrap(),
        inputs,
        |id, ()| {
            if first.swap(false, Ordering::SeqCst) {
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            } else {
                release.send(()).unwrap();
            }
            Ok(id)
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(results.len(), 2);
    assert_ne!(results[0].0, results[1].0);
    assert!(results.iter().all(|(file, result)| file == result));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn a_prechecked_cycle_member_survives_cancellation_without_partial_publication() {
    let snapshot = authored_sources(
        &mut SourceDatabase::default(),
        [
            ("app", "", "use slow as _; use fast as _;"),
            ("slow", "", ""),
            ("fast", "", "use middle as _;"),
            ("middle", "", "use common as _;"),
            ("common", "", "use middle as _;"),
        ],
        &[
            ("app", "slow", "slow"),
            ("app", "fast", "fast"),
            ("fast", "middle", "middle"),
            ("middle", "common", "common"),
            ("common", "middle", "middle"),
        ],
    );
    let cancel = CancellationToken::default();
    let view = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
    let graph = view.module_graph();
    let order = graph
        .reachable_order(&ModuleIdentity::root("app"), &cancel)
        .unwrap();
    let jobs = NonZeroUsize::new(4).unwrap();
    let middle = graph.node(&ModuleIdentity::root("middle")).unwrap().file;
    view.analyze_modules([middle], &cancel).unwrap();
    let checked = |id| view.0.modules[&id].checked.get().is_some();
    let files = order
        .iter()
        .map(|id| graph.node(id).unwrap().file)
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 5);
    let stop = cancel.clone();
    on_checkpoint(Checkpoint::Publish, move || stop.cancel());
    assert!(matches!(
        view.analyze_program(&order, jobs, None, &cancel),
        Err(AnalysisError::Cancelled)
    ));
    for &file in &files {
        assert_eq!(checked(file), file == middle);
    }
    view.analyze_program(&order, jobs, None, &CancellationToken::default())
        .unwrap();
    assert!(files.iter().copied().all(checked));
}

#[test]
fn parallel_program_checks_reuse_bodies_and_keep_serial_diagnostic_order() {
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let jobs = NonZeroUsize::new(2).unwrap();
    let root = |view: &ProjectView| {
        view.module_by_identity(&ModuleIdentity::root("server"))
            .unwrap()
            .source()
            .id()
    };
    let before = db
        .snapshot(diamond(&mut sources, COMBAT, LOOT, SERVER), &cancel)
        .unwrap();
    let checked = before
        .check_program_with_jobs(root(&before), jobs, &cancel)
        .unwrap();
    assert_eq!(checked.modules().len(), 4);
    assert!(
        checked
            .dependencies(&ModuleIdentity::root("admin"))
            .is_none()
    );

    let hits = db.semantic_cache.hits().bodies;
    let changed = diamond(&mut sources, &COMBAT.replace("19", "20"), LOOT, SERVER);
    let updated = db.snapshot(changed, &cancel).unwrap();
    updated
        .check_program_with_jobs(root(&updated), jobs, &cancel)
        .unwrap();
    assert_eq!(db.semantic_cache.hits().bodies - hits, 3);

    let bad = "pub fn points() -> i32 { val _seen = rules::bonus(); false }";
    let failed = diamond(&mut sources, bad, bad, &format!("use admin as _; {SERVER}"));
    let errors = |view: ProjectView, jobs| {
        let Err(ProgramCheckError::Diagnostics(errors)) =
            view.check_program_with_jobs(root(&view), jobs, &cancel)
        else {
            panic!("expected errors in the participating dependencies");
        };
        errors
            .into_iter()
            .map(|e| (e.file, e.revision, e.diagnostic))
            .collect::<Vec<_>>()
    };
    let parallel = errors(db.snapshot(failed.clone(), &cancel).unwrap(), jobs);
    let serial = errors(
        SemanticDb::default()
            .snapshot(failed.clone(), &cancel)
            .unwrap(),
        NonZeroUsize::MIN,
    );
    assert_eq!(parallel, serial);
    assert!(parallel.iter().all(|(_, _, d)| matches!(
        &d.kind,
        DiagnosticKind::ReturnTypeMismatch { expected, found, .. } if expected == "i32" && found == "bool"
    )), "{parallel:?}");
    let expected = ["admin", "combat", "loot"]
        .map(|name| failed.module(&ModuleIdentity::root(name)).unwrap().id());
    assert_eq!(
        parallel.iter().map(|(file, ..)| *file).collect::<Vec<_>>(),
        expected
    );
}
