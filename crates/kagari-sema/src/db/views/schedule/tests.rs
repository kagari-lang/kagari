use super::*;
#[cfg(not(target_family = "wasm"))]
use crate::tests::authored_sources;
use crate::{
    db::{ProjectView, SemanticDb},
    program::ProgramCheckError,
};
use kagari_base::identity::PackageId;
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
fn shared_provider_finishes_once_before_both_workers_and_cancellation_stops_the_root() {
    let source = diamond(&mut SourceDatabase::default(), COMBAT, LOOT, SERVER);
    let cancel = CancellationToken::default();
    let view = SemanticDb::default().snapshot(source, &cancel).unwrap();
    let graph = view.module_graph();
    let order = graph
        .reachable_order(&ModuleIdentity::root("server"), &cancel)
        .unwrap();
    let schedule = || Schedule::new(graph, &order, NonZeroUsize::new(2).unwrap()).unwrap();
    let inputs = || {
        order
            .iter()
            .map(|module| (graph.node(module).unwrap().file, module.package().as_str()))
            .collect()
    };
    let visits = Mutex::new(Vec::new());
    let first = AtomicBool::new(true);
    let (release, wait) = sync_channel(1);
    let wait = Mutex::new(wait);
    schedule()
        .run(
            inputs(),
            |_, name| {
                match name {
                    "rules" => assert!(visits.lock().unwrap().is_empty()),
                    "combat" | "loot" => {
                        assert_eq!(visits.lock().unwrap().first(), Some(&"rules"));
                        // The first worker cannot advance until the sibling starts.
                        if first.swap(false, Ordering::SeqCst) {
                            wait.lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(10))
                                .unwrap();
                        } else {
                            release.send(()).unwrap();
                        }
                    }
                    "server" => assert_eq!(visits.lock().unwrap().len(), 3),
                    _ => panic!("unreferenced package entered the schedule"),
                }
                visits.lock().unwrap().push(name);
                Ok(())
            },
            &cancel,
        )
        .unwrap();
    let mut visits = visits.into_inner().unwrap();
    visits[1..3].sort();
    assert_eq!(visits, ["rules", "combat", "loot", "server"]);

    let stopped = schedule().run(
        inputs(),
        |_, name| {
            assert_ne!(name, "server");
            if name == "loot" {
                cancel.cancel();
            }
            Ok(())
        },
        &cancel,
    );
    assert!(matches!(stopped, Err(Cancelled)));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn one_package_can_run_two_module_checks_together() {
    let snapshot = authored_sources(
        &mut SourceDatabase::default(),
        [
            ("game", "entry", "use crate::rules as _;"),
            ("game", "rules", ""),
        ],
        &[],
    );
    let cancel = CancellationToken::default();
    let view = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
    let graph = view.module_graph();
    let order = graph
        .reachable_order(&ModuleIdentity::new("game", ["entry"]).unwrap(), &cancel)
        .unwrap();
    let inputs = order
        .iter()
        .map(|id| (graph.node(id).unwrap().file, ()))
        .collect();
    let (release, wait) = sync_channel(1);
    let wait = Mutex::new(wait);
    let first = AtomicBool::new(true);
    let results = Schedule::new(graph, &order, NonZeroUsize::new(2).unwrap())
        .unwrap()
        .run(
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
fn a_cycle_releases_its_consumer_without_waiting_for_an_unrelated_supplier() {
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
    let inputs = order
        .iter()
        .filter(|id| id.package().as_str() != "middle")
        .map(|id| (graph.node(id).unwrap().file, id.package().as_str()))
        .collect();
    let (release, wait) = sync_channel(1);
    let wait = Mutex::new(wait);
    let common = AtomicBool::new(false);
    let slow = AtomicBool::new(false);
    let results = Schedule::new(graph, &order, NonZeroUsize::new(2).unwrap())
        .unwrap()
        .run(
            inputs,
            |_, name| {
                match name {
                    "slow" => {
                        wait.lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap();
                        slow.store(true, Ordering::SeqCst);
                    }
                    "common" => common.store(true, Ordering::SeqCst),
                    "fast" => {
                        assert!(common.load(Ordering::SeqCst));
                        release.send(()).unwrap();
                    }
                    "app" => assert!(slow.load(Ordering::SeqCst)),
                    _ => panic!("a prechecked module entered the queue"),
                }
                Ok(())
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(results.len(), 4);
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
