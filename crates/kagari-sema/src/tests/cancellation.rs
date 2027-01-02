//! Deterministic interruption after work begins, without thread timing or sleeps.

use crate::{
    analysis::{eligibility::BodyEligibility, error::AnalysisError},
    callable::CallableSignature,
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
    program::ProgramCheckError,
    typeck::scalar::ScalarValue,
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_syntax::parser::ParseLimits;
use kagari_types::scalar::IntegerType;
use std::{
    cell::RefCell,
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
        mpsc::sync_channel,
    },
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checkpoint {
    BodyNodes,
    Constraints,
    TraitCandidates,
    DerivePredicates,
    Constants,
    Publish,
    PublishSignatures,
    SignatureWait,
    ModuleWait,
    ModuleStart,
}

struct Request {
    point: Checkpoint,
    remaining: usize,
    visits: usize,
    triggered: bool,
    cancel: CancellationToken,
}

struct Hook {
    point: Checkpoint,
    run: Box<dyn FnOnce()>,
}

thread_local! {
    static REQUEST: RefCell<Option<Request>> = const { RefCell::new(None) };
    static COMPUTE_BODY: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(crate) fn checkpoint(point: Checkpoint) {
    let hook = HOOK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_some_and(|hook| hook.point == point) {
            slot.take().map(|hook| hook.run)
        } else {
            None
        }
    });
    if let Some(hook) = hook {
        hook();
    }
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

pub(crate) fn on_checkpoint(point: Checkpoint, hook: impl FnOnce() + 'static) {
    HOOK.with(|slot| {
        assert!(
            slot.replace(Some(Hook {
                point,
                run: Box::new(hook)
            }))
            .is_none()
        );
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
fn flat_chain_cancellation_stops_mid_spine_and_allows_a_clean_retry() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "cancel-chain.kgr",
            format!(
                "struct Node {{ val next: Node }} fn chain(x: Node) -> Node {{ x{} }}",
                ".next".repeat(256)
            ),
            SourceLayer::Base,
        )
        .unwrap();
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    db.set_parse_limits(ParseLimits {
        max_tree_depth: 512,
        ..Default::default()
    });
    let project = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let module = project.module(file).unwrap();
    module.signatures(&cancel).unwrap();

    // No arguments or sibling expressions can supply these checkpoints.
    const INTERRUPT_AT: usize = 96;
    let _reset = ResetRequest;
    REQUEST.with_borrow_mut(|slot| {
        *slot = Some(Request {
            point: Checkpoint::BodyNodes,
            remaining: INTERRUPT_AT,
            visits: 0,
            triggered: false,
            cancel: cancel.clone(),
        });
    });
    let interrupted = module.analyze(&cancel);
    let request = REQUEST.with_borrow_mut(|slot| slot.take().unwrap());
    assert!(request.triggered, "only {} node visits", request.visits);
    assert!(
        request.visits < INTERRUPT_AT + 64,
        "{} visits",
        request.visits
    );
    assert!(matches!(interrupted, Err(AnalysisError::Cancelled)));

    let retry = module.analyze(&Default::default()).unwrap();
    assert!(retry.diagnostics().is_empty(), "{:?}", retry.diagnostics());
    let facts = retry.facts();
    let module = &facts.lowered.module;
    let body = module
        .function_body(module.headers.functions[0].id)
        .unwrap();
    let tail = module.block(body).tail_expr().unwrap();
    assert_eq!(
        facts.typed.type_table().expr_type(tail),
        Some(facts.typed.signatures().functions()[0].return_type.clone())
    );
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

#[test]
fn signature_wait_cancels_independently_and_retries_a_cancelled_producer() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "signature-retry.kgr",
            include_str!("../../tests/fixtures/analysis/statics/selected_body_initializers.kgr")
                .into(),
            SourceLayer::Base,
        )
        .unwrap();
    let input = sources.snapshot();
    let project = SemanticDb::default()
        .snapshot(input.clone(), &Default::default())
        .unwrap();
    let module = project.module(file).unwrap();
    let deadline = Duration::from_secs(10);
    let producer = CancellationToken::default();
    let abandoned = CancellationToken::default();
    let preparations = Arc::new(AtomicUsize::new(0));
    let [retained, shared] = thread::scope(|threads| {
        let (preparing, producer_at_publish) = sync_channel(1);
        let (release, producer_can_continue) = sync_channel(1);
        let first_cancel = &producer;
        let first = threads.spawn(move || {
            on_checkpoint(Checkpoint::PublishSignatures, move || {
                preparing.send(()).unwrap();
                producer_can_continue.recv_timeout(deadline).unwrap();
            });
            module.signatures(first_cancel)
        });
        producer_at_publish.recv_timeout(deadline).unwrap();

        let (waiting, waiter_has_entered) = sync_channel(1);
        let (exited, cancelled_waiter) = sync_channel(1);
        let waiter_cancel = &abandoned;
        threads.spawn(move || {
            on_checkpoint(Checkpoint::SignatureWait, move || waiting.send(()).unwrap());
            exited.send(module.signatures(waiter_cancel)).unwrap();
        });
        waiter_has_entered.recv_timeout(deadline).unwrap();
        abandoned.cancel();
        assert!(matches!(
            cancelled_waiter.recv_timeout(deadline),
            Ok(Err(AnalysisError::Cancelled))
        ));
        assert!(project.signature_reuse().is_none());

        let (waiting, retry_has_entered) = sync_channel(2);
        let retries = [waiting.clone(), waiting].map(|waiting| {
            let preparations = preparations.clone();
            threads.spawn(move || {
                on_checkpoint(Checkpoint::SignatureWait, move || {
                    on_checkpoint(Checkpoint::PublishSignatures, move || {
                        preparations.fetch_add(1, Ordering::Relaxed);
                    });
                    waiting.send(()).unwrap();
                });
                module.signatures(&Default::default())
            })
        });
        for _ in &retries {
            retry_has_entered.recv_timeout(deadline).unwrap();
        }
        producer.cancel();
        release.send(()).unwrap();
        assert!(matches!(
            first.join().unwrap(),
            Err(AnalysisError::Cancelled)
        ));
        retries.map(|retry| retry.join().unwrap().unwrap())
    });
    let published = module.signatures(&Default::default()).unwrap();
    assert!(std::ptr::eq(published, retained));
    assert!(std::ptr::eq(published, shared));
    assert_eq!(preparations.load(Ordering::Relaxed), 1);

    let cold = SemanticDb::default()
        .snapshot(input, &Default::default())
        .unwrap();
    let cold_module = cold.module(file).unwrap();
    let cold_signatures = cold_module.signatures(&Default::default()).unwrap();
    let published = published.functions();
    let cold_functions = cold_signatures.functions();
    assert_eq!(published.len(), cold_functions.len());
    for (function, cold_function) in published.iter().zip(cold_functions) {
        assert_eq!(function.name, cold_function.name);
        assert!(function.parameters().eq(cold_function.parameters()));
        assert_eq!(function.return_type, cold_function.return_type);
    }
    assert_eq!(
        module.signature_diagnostics(&Default::default()).unwrap(),
        cold_module
            .signature_diagnostics(&Default::default())
            .unwrap()
    );
}
