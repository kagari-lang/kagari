//! Deterministic interruption after work begins, without thread timing or sleeps.

use crate::{
    analysis::{eligibility::BodyEligibility, error::AnalysisError},
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
    program::ProgramCheckError,
    typeck::scalar::ScalarValue,
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::scalar::IntegerType;
use std::{
    cell::RefCell,
    sync::{Arc, Barrier, mpsc::sync_channel},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checkpoint {
    BodyNodes,
    Constraints,
    TraitCandidates,
    Constants,
    Publish,
    PublishSignatures,
}

struct Request {
    point: Checkpoint,
    remaining: usize,
    visits: usize,
    triggered: bool,
    cancel: CancellationToken,
}

thread_local! {
    static REQUEST: RefCell<Option<Request>> = const { RefCell::new(None) };
    static COMPUTE_BODY: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(crate) fn checkpoint(point: Checkpoint) {
    REQUEST.with(|request| {
        let mut request = request.borrow_mut();
        if let Some(request) = request.as_mut()
            && request.point == point
        {
            request.visits += 1;
            if !request.triggered {
                request.remaining -= 1;
                if request.remaining == 0 {
                    request.triggered = true;
                    request.cancel.cancel();
                }
            }
        }
    });
}

pub(crate) fn body_compute_checkpoint() {
    if let Some(hook) = COMPUTE_BODY.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

struct ResetRequest;

impl Drop for ResetRequest {
    fn drop(&mut self) {
        REQUEST.with(|request| *request.borrow_mut() = None);
    }
}

#[test]
fn interrupted_analysis_returns_no_result_and_preserves_readable_snapshots() {
    let text = format!(
        "const START: i32 = 1 + 2; trait Marker {{}} impl Marker for i32 {{}} fn id<T: Marker>(x: T) -> T {{ x }} fn main() -> i32 {{ var sum = START; val step = 1; {} id(sum) }}",
        "sum += step; ".repeat(128),
    );
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cancel.kgr", text.clone(), SourceLayer::Base)
        .unwrap();
    let original = sources.snapshot();
    let mut db = SemanticDb::default();
    let old = db.snapshot(original, &Default::default()).unwrap();
    assert!(
        old.module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let check_start = |snapshot: &ProjectView, value| {
        let facts = snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts();
        let start = facts
            .lowered
            .module
            .headers
            .consts
            .iter()
            .find(|item| item.name == "START")
            .unwrap();
        assert_eq!(
            facts.typed.const_values().get(&start.id),
            Some(&ScalarValue::integer(value, IntegerType::I32).unwrap())
        );
    };
    sources
        .set(
            "cancel.kgr",
            text.replace("1 + 2", "1 + 3"),
            SourceLayer::Overlay,
        )
        .unwrap();

    for point in [
        Checkpoint::PublishSignatures,
        Checkpoint::BodyNodes,
        Checkpoint::Constraints,
        Checkpoint::TraitCandidates,
        Checkpoint::Constants,
        Checkpoint::Publish,
    ] {
        let cancel = CancellationToken::default();
        let _reset = ResetRequest;
        REQUEST.with(|request| {
            *request.borrow_mut() = Some(Request {
                point,
                remaining: if matches!(point, Checkpoint::Publish | Checkpoint::PublishSignatures) {
                    if point == Checkpoint::Publish { 2 } else { 1 }
                } else {
                    2
                },
                visits: 0,
                triggered: false,
                cancel: cancel.clone(),
            })
        });
        // These hooks must interrupt checker work, not a previously completed
        // cache entry from another iteration of this test.
        let mut cold_db = old.inputs().database().unwrap();
        let project = cold_db
            .snapshot(sources.snapshot(), &cancel)
            .expect("declaration depth");
        let module = project.module(file).unwrap();
        if matches!(point, Checkpoint::Constants | Checkpoint::BodyNodes) {
            module.signatures(&cancel).expect("signature depth");
        }
        if point == Checkpoint::PublishSignatures {
            let result = project.check_program(file, &cancel);
            assert!(
                matches!(result, Err(ProgramCheckError::Cancelled)),
                "{result:?}"
            );
        } else {
            let result = module.analyze(&cancel);
            assert!(
                matches!(result, Err(AnalysisError::Cancelled)),
                "{point:?}: {result:?}"
            );
        }
        let request = REQUEST.with(|request| request.borrow_mut().take().unwrap());
        assert!(
            request.triggered,
            "{point:?} never reached its work checkpoint"
        );
        if point == Checkpoint::BodyNodes {
            assert!(
                request.visits <= 65,
                "node batch failed to stop: {}",
                request.visits
            );
        }
        check_start(&old, 3);
        check_start(&project, 4);
    }
    let fresh = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        fresh
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    check_start(&fresh, 4);
    assert_ne!(
        old.module(file).unwrap().source().revision(),
        fresh.module(file).unwrap().source().revision()
    );
    let DeclarationId::Definition(ref owner) = fresh
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .declarations
        .iter()
        .find(|declaration| declaration.name == "main")
        .unwrap()
        .id
    else {
        panic!("function definition")
    };
    let previous_body_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let previous_body = previous_body_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    sources
        .set(
            "cancel.kgr",
            text.replace("1 + 2", "1 + 4"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let cancel = CancellationToken::default();
    let _reset = ResetRequest;
    REQUEST.with(|request| {
        *request.borrow_mut() = Some(Request {
            point: Checkpoint::Publish,
            remaining: 1,
            visits: 0,
            triggered: false,
            cancel: cancel.clone(),
        })
    });
    let result_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = result_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &cancel);
    assert!(REQUEST.with(|request| request.borrow_mut().take().unwrap().triggered));
    assert!(matches!(result, Err(AnalysisError::Cancelled)));
    let current_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(
        previous_body.source().text(),
        text.replace("1 + 2", "1 + 3")
    );
    assert_eq!(current.source().text(), text.replace("1 + 2", "1 + 4"));
    for body in [&previous_body, &current] {
        assert_eq!(body.eligibility(), BodyEligibility::Complete);
        assert!(body.diagnostics().is_empty());
    }
}

#[test]
fn concurrent_body_miss_observes_its_own_midflight_cancellation() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "concurrent.kgr",
            "fn compute() -> i32 { 17 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let project = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let module = project.module(file).unwrap();
    module.signatures(&cancel).unwrap();
    let DeclarationId::Definition(owner) = &module
        .declarations()
        .iter()
        .find(|item| item.name == "compute")
        .unwrap()
        .id
    else {
        panic!("function definition");
    };
    let release_first = Arc::new(Barrier::new(2));
    let release = release_first.clone();
    let deadline = Duration::from_secs(10);
    thread::scope(|threads| {
        let (first_active, first_entered) = sync_channel(1);
        let first = threads.spawn(move || {
            COMPUTE_BODY.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    first_active.send(()).unwrap();
                    // The parent releases this even if the second request cannot enter.
                    release.wait();
                }))
            });
            module
                .body(owner, &CancellationToken::default())
                .unwrap()
                .unwrap()
                .is_valid()
        });
        first_entered
            .recv()
            .expect("first request entered its body checker");
        let (second_active, second_entered) = sync_channel(1);
        let (release_second, wait_second) = sync_channel(1);
        let (finished, result) = sync_channel(1);
        let second_cancel = cancel.clone();
        let second = threads.spawn(move || {
            COMPUTE_BODY.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    second_active.send(()).unwrap();
                    wait_second.recv_timeout(deadline).unwrap();
                }))
            });
            let outcome = module.body(owner, &second_cancel);
            finished
                .send(matches!(outcome, Err(AnalysisError::Cancelled)))
                .unwrap();
        });
        let started = second_entered.recv_timeout(deadline);
        cancel.cancel();
        let _ = release_second.send(());
        let cancelled_without_first = result.recv_timeout(deadline);
        release_first.wait();
        second.join().unwrap();
        assert!(first.join().unwrap());
        started.expect("second uncancelled request must enter while the first is parked");
        assert_eq!(cancelled_without_first, Ok(true));
    });
    assert!(matches!(
        module.body(owner, &cancel),
        Err(AnalysisError::Cancelled)
    ));
    assert!(
        module
            .body(owner, &CancellationToken::default())
            .unwrap()
            .unwrap()
            .is_valid()
    );
}
