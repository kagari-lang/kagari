//! Fault, context and generation boundaries distinct from pair scheduling policy.
use super::{
    Fixture,
    lifecycle::providers,
    scheduler::{HostLoop, decode, result, scheduled},
    slice,
};
use crate::{
    context::ExecutionContext,
    engine::{
        EngineConfig,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
};
use kagari_common::identity::metadata::DefinitionMetadata;
use kagari_runtime::reload::ReloadValidationError;
use kagari_runtime::{
    Runtime,
    error::{
        RuntimeError, RuntimeErrorKind, fault::EngineFault, reason::ErrorReason, trap::TrapReason,
    },
    error_trace::ErrorTrace,
    execution::owned::DriveResult,
    frame::ExecutionFrame,
    module::ExecutableModule,
    native::{
        adapter::Async,
        assembly::authoring::PendingBinding,
        binding::NativeResult,
        completion::{Completion, CompletionStatus},
        future::NativeStart,
        host,
    },
    scheduler::tasks::TaskEvent,
    session::{ExecutionEvent, ExecutionObserver},
    value::view::ValueView,
};

use kagari_types::declaration::host::{HostCallPolicy, HostFunctionEffects};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

#[derive(Debug)]
struct FatalBranchEntry(Arc<Mutex<Option<Arc<ErrorTrace>>>>);

impl ExecutionObserver for FatalBranchEntry {
    fn begin(&mut self, runtime: &Runtime, _: &ExecutableModule) -> NativeResult<()> {
        let trace = runtime.capture_error_trace();
        *self.0.lock().unwrap() = Some(trace.clone());
        Err(RuntimeError::from(EngineFault::HostInvariant(
            "recognizable branch entry fault",
        ))
        .with_trace(trace))
    }

    fn observe(
        &mut self,
        _: &Runtime,
        _: ExecutionEvent,
        _: &[ExecutionFrame],
    ) -> NativeResult<()> {
        Ok(())
    }
}

#[test]
fn groups_fatal_branch_entry_preserves_selected_failure() {
    for (nested, task_root) in [(false, false), (true, false), (true, true)] {
        let mut f = Fixture::authored(
            include_str!("../../../../../tests/fixtures/embedding/async/group-fatal-entry.kgr"),
            Default::default(),
        );
        let members = f
            .runtime
            .select_program(&f.module)
            .unwrap()
            .members()
            .collect::<Vec<_>>();
        let host = HostLoop::new();
        assert!(f.runtime.poll(&mut host.context()).is_pending());
        let scope = task_root.then(|| {
            f.runtime
                .create_task_scope_with_context(&f.module, &Default::default())
                .unwrap()
        });
        let mut ticket = if let Some(scope) = &scope {
            let factory = f.invoke("factory", &[]);
            drop(
                f.runtime
                    .spawn_task(&(scope.capability()).clone(), &factory)
                    .unwrap()
                    .unwrap(),
            );
            None
        } else {
            Some(scheduled(
                if nested { "nested" } else { "direct" },
                &[],
                &mut f,
            ))
        };
        host.until(&mut f.runtime, || f.starts.load(Ordering::SeqCst) == 2);
        host.settle(&mut f.runtime);
        let trace = Arc::new(Mutex::new(None));
        f.runtime
            .set_execution_observer(FatalBranchEntry(trace.clone()))
            .unwrap();
        let right = f.sent.lock().unwrap().pop().unwrap();
        assert_eq!(right.complete(Ok(2)), CompletionStatus::Accepted);
        let Poll::Ready(Err(error)) = f.runtime.poll(&mut host.context()) else {
            panic!("fatal branch must terminate the scheduler");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
        let message = error.to_string();
        let terminal_trace = error.trace().cloned();
        assert!(f.runtime.is_quarantined());
        assert_eq!(
            f.cancels.load(Ordering::SeqCst),
            2,
            "waiting sibling and unpolled right consumer cleaned before publication"
        );
        let late = f.sent.lock().unwrap().pop().unwrap();
        assert_eq!(late.complete(Ok(9)), CompletionStatus::Stale);
        let selected = trace.lock().unwrap().clone().unwrap();
        assert!(
            selected
                .frames
                .iter()
                .any(|frame| frame.function_name.contains("right"))
        );
        let failure = if let Some(ticket) = &mut ticket {
            let failure = result(ticket).unwrap_err();
            assert!(Arc::ptr_eq(failure.trace().unwrap(), &selected));
            failure
        } else {
            let Some(TaskEvent::Failed(event)) = f.runtime.take_task_event() else {
                panic!("owning Task must publish its selected failure")
            };
            assert_eq!(event.failure.error.trace().unwrap().frames, selected.frames);
            event.failure.error
        };
        assert_eq!(failure.kind(), RuntimeErrorKind::EngineFault);
        assert_eq!(failure.to_string(), "recognizable branch entry fault");
        assert_eq!(message, "recognizable branch entry fault");
        assert!(Arc::ptr_eq(terminal_trace.as_ref().unwrap(), &selected));
        drop(scope);
        f.runtime.drain_cancelled_tasks().unwrap();
        assert!(f.runtime.execution_id().is_none());
        assert_eq!(f.runtime.resources().counters().current_call_depth, 0);
        for member in members {
            assert_eq!(
                f.runtime
                    .modules()
                    .retention_counts(member.key())
                    .active_calls,
                0
            );
        }
    }
}

#[test]
fn groups_cleanup_fault_overrides_err_and_drains_nested_siblings() {
    for fatal_entry in [false, true] {
        group_cleanup_fault_case(fatal_entry);
    }
}

fn group_cleanup_fault_case(fatal_entry: bool) {
    let starts = Arc::new(AtomicUsize::new(0));
    let cancels = Arc::new(AtomicUsize::new(0));
    let completions = Arc::new(Mutex::new(Vec::new()));
    let declaration = providers::declaration(
        "test",
        &["fault"],
        include_str!("../../../../../tests/fixtures/embedding/async/group-fault-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&declaration);
    let (started, cancelled, sent) = (starts.clone(), cancels.clone(), completions.clone());
    bindings
        .bind::<Async<(i32,)>, i32>(
            NativeTarget::Function { name: "wait" },
            move |(input,), done: Completion<i32>| {
                started.fetch_add(1, Ordering::SeqCst);
                sent.lock().unwrap().push(done);
                let cancelled = cancelled.clone();
                Ok(NativeStart::cancellable(move || {
                    cancelled.fetch_add(1, Ordering::SeqCst);
                    assert_ne!(input, 10, "host cancellation cleanup fault");
                }))
            },
        )
        .unwrap();
    let mut f = Fixture::with_authored(
        Default::default(),
        vec![bindings],
        Default::default(),
        |engine, packages| {
            providers::decode(
                engine,
                include_str!(
                    "../../../../../tests/fixtures/embedding/async/group-cleanup-fault.kgr"
                ),
                packages,
            )
        },
    );

    let members = f
        .runtime
        .select_program(&f.module)
        .unwrap()
        .members()
        .collect::<Vec<_>>();
    let host = HostLoop::new();
    assert!(f.runtime.poll(&mut host.context()).is_pending());
    let future = f.invoke("run", &[]);
    let selected_execution = f.start_future(&future);
    let mut ticket = f
        .runtime
        .schedule_execution(selected_execution, |_, _| -> Result<(), _> {
            panic!("fault must precede publication")
        })
        .unwrap();
    host.until(&mut f.runtime, || {
        starts.load(Ordering::SeqCst) == 2 && f.starts.load(Ordering::SeqCst) == 1
    });
    host.settle(&mut f.runtime);
    let trace = Arc::new(Mutex::new(None));
    if fatal_entry {
        f.runtime
            .set_execution_observer(FatalBranchEntry(trace.clone()))
            .unwrap();
    }
    f.sent.lock().unwrap().pop().unwrap().complete(Ok(1));
    let Poll::Ready(Err(error)) = f.runtime.poll(&mut host.context()) else {
        panic!("cleanup fault must terminate the scheduler");
    };
    let message = error.to_string();
    let terminal_trace = error.trace().cloned();
    assert!(f.runtime.is_quarantined());
    let error = result(&mut ticket).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
    assert_eq!(error.to_string(), "owned execution cleanup failed");
    assert_eq!(message, "owned execution cleanup failed");
    if fatal_entry {
        let original = trace.lock().unwrap().clone().unwrap();
        assert!(!original.frames.is_empty());
        assert!(Arc::ptr_eq(error.trace().unwrap(), &original));
        assert!(Arc::ptr_eq(terminal_trace.as_ref().unwrap(), &original));
    }
    assert_eq!(
        cancels.load(Ordering::SeqCst),
        2,
        "faulting cleanup does not skip the sibling"
    );
    for late in completions.lock().unwrap().drain(..) {
        assert_eq!(late.complete(Ok(9)), CompletionStatus::Stale);
    }
    // The collector is not serviceable after quarantine. Assert actual execution
    // retirement, not the raw directory count that includes pending root drops.
    assert!(f.runtime.execution_id().is_none());
    assert_eq!(f.runtime.resources().counters().current_call_depth, 0);
    for member in members {
        assert_eq!(
            f.runtime
                .modules()
                .retention_counts(member.key())
                .active_calls,
            0
        );
    }
}

#[test]
fn groups_child_trap_and_sticky_parent_cancel_close_waits() {
    let mut f = Fixture::authored(
        include_str!("../../../../../tests/fixtures/embedding/async/group-sticky-cancel.kgr"),
        Default::default(),
    );
    let host = HostLoop::new();
    assert!(f.runtime.poll(&mut host.context()).is_pending());
    let mut ticket = scheduled("trap", &[], &mut f);
    host.until(&mut f.runtime, || ticket.is_finished());
    assert_eq!(
        result(&mut ticket).unwrap_err().kind(),
        RuntimeErrorKind::ScriptTrap
    );
    assert_eq!(f.cancels.load(Ordering::SeqCst), 1);
    assert_eq!(
        f.sent.lock().unwrap().pop().unwrap().complete(Ok(2)),
        CompletionStatus::Stale
    );
    let context = ExecutionContext::default();
    let future = f.invoke("waiting", &[]);
    let execution = f
        .runtime
        .start_future(&future, context.interpreter_options().unwrap())
        .unwrap();
    let mut ticket = f.runtime.schedule_execution(execution, decode).unwrap();
    host.until(&mut f.runtime, || f.starts.load(Ordering::SeqCst) == 3);
    host.settle(&mut f.runtime);
    for complete in f.sent.lock().unwrap().drain(..) {
        complete.complete(Ok(3));
    }
    context.cancellation.cancel();
    host.until(&mut f.runtime, || ticket.is_finished());
    assert_eq!(
        result(&mut ticket).unwrap_err().kind(),
        RuntimeErrorKind::Cancelled,
        "parent termination wins over already-ready branch values"
    );
    host.settle(&mut f.runtime);
}

#[test]
fn groups_share_parent_inputs_rng_and_host_recording() {
    let random = Arc::new(Mutex::new(Vec::new()));
    let source = include_str!("../../../../../tests/fixtures/embedding/async/group-context.kgr");
    let declaration = providers::declaration(
        "test",
        &["context"],
        include_str!("../../../../../tests/fixtures/embedding/async/group-context-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&declaration);
    let policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_call_host_services: true,
            ..Default::default()
        },
    };
    let observed = random.clone();
    let contract_policy = policy.clone();
    bindings
        .bind_contract(
            NativeTarget::Function { name: "probe" },
            move |function, _| {
                Ok(DefinitionMetadata::checked(
                    function.definitions().clone(),
                    NativeCallableContract {
                        host_policy: Some(contract_policy),
                        ..Default::default()
                    },
                    &Default::default(),
                )
                .unwrap())
            },
            PendingBinding::implementation(host::callback(policy, move |cx, _| {
                assert_eq!(cx.execution_time_millis().unwrap(), 123);
                observed
                    .lock()
                    .unwrap()
                    .push(cx.next_execution_random_u64().unwrap());
                let root = cx.runtime().execution_root().unwrap();
                let execution = cx.runtime().execution_id();
                let options = cx.runtime().execution_options();
                let value = cx
                    .runtime_mut()
                    .execute_module(&root, "reentry", options)
                    .unwrap();
                assert_eq!(cx.runtime().execution_id(), execution);
                assert_eq!(value.return_value.as_i32(), Some(1));
                Ok(ValueView::from(1_i32))
            })),
        )
        .unwrap();
    let mut f = Fixture::with_authored(
        Default::default(),
        vec![bindings],
        Default::default(),
        |engine, packages| providers::decode(engine, source, packages),
    );

    let mut context = ExecutionContext {
        tracing_enabled: true,
        ..Default::default()
    };
    context.inputs.unix_time_millis = 123;
    context.inputs.random_seed = 567;
    let host = HostLoop::new();
    assert!(f.runtime.poll(&mut host.context()).is_pending());
    for entry in ["grouped", "serial"] {
        let future = f.invoke(entry, &[]);
        let execution = f
            .runtime
            .start_future(&future, context.interpreter_options().unwrap())
            .unwrap();
        let mut ticket = f
            .runtime
            .schedule_execution(execution, |runtime, value| {
                let owner = runtime.execution_root().unwrap();
                let mut session = runtime.begin_execution(&owner, runtime.execution_options())?;
                let trace = session.trace().unwrap();
                assert_eq!(
                    trace.host_calls.len(),
                    4,
                    "branch calls record into original invocation"
                );
                assert!(trace.host_calls.iter().all(|call| call.outcome.is_some()));
                decode(session.runtime_mut(), value)
            })
            .unwrap();
        host.until(&mut f.runtime, || ticket.is_finished());
        assert_eq!(result(&mut ticket).unwrap(), 3);
        let old = f.runtime.select_program(&f.module).unwrap().key();
        let replacement = providers::replacement(&f.engine, source);
        let candidate = f
            .runtime
            .program(&f.module)
            .unwrap()
            .prepare_replacement(replacement.program(), &Default::default())
            .unwrap();
        f.runtime
            .replace_program(&f.module, &candidate, Default::default())
            .unwrap();
        f.program = replacement;
        f.runtime.collect_garbage().unwrap();
        assert!(f.runtime.modules().loaded(old).is_none());
        let repeated = f.start_future(&future);
        let DriveResult::Complete(Err(error)) = f.runtime.drive(&repeated, slice()).unwrap() else {
            panic!("a consumed Future must fail on drive without reentering script")
        };
        assert_eq!(
            error.reason(),
            &ErrorReason::Trap(TrapReason::FutureHasAlreadyBeenAwaited)
        );
    }
    let values = random.lock().unwrap();
    assert_eq!(values.len(), 8);
    assert_eq!(
        &values[..4],
        &values[4..],
        "siblings share one deterministic stream"
    );
    assert!(values[..4].windows(2).all(|pair| pair[0] != pair[1]));
}

#[test]
fn groups_keep_admitted_bodies_but_call_current_helpers_after_reload() {
    let source = include_str!("../../../../../tests/fixtures/embedding/async/group-reload.kgr");
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let mut f = Fixture::authored(source, config);
    f.runtime.collect_garbage().unwrap();
    let baseline = f.runtime.gc_stats();
    let old = f.runtime.select_program(&f.module).unwrap().key();
    let cold = f.invoke("run", &[]);
    let mut waiting = scheduled("run", &[], &mut f);
    let host = HostLoop::new();
    assert!(f.runtime.poll(&mut host.context()).is_pending());
    host.until(&mut f.runtime, || f.starts.load(Ordering::SeqCst) == 2);
    let original_version = "pub fn version() -> i32 {\n    1\n}";
    assert_eq!(source.matches(original_version).count(), 1);
    let program = providers::replacement(
        &f.engine,
        &source.replace(original_version, "pub fn version() -> i32 {\n    100\n}"),
    );
    f.runtime
        .program(&f.module)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(program.program(), &Default::default()))
        .and_then(|candidate| {
            f.runtime
                .replace_program(&f.module, &candidate, Default::default())
        })
        .unwrap();
    f.program = program;
    let selected_execution = f.start_future(&cold);
    let mut retained = f
        .runtime
        .schedule_execution(selected_execution, decode)
        .unwrap();
    drop(cold);
    host.until(&mut f.runtime, || f.starts.load(Ordering::SeqCst) == 4);
    f.runtime.collect_garbage().unwrap();
    assert!(f.runtime.modules().loaded(old).is_some());
    for done in f.sent.lock().unwrap().drain(..) {
        done.complete(Ok(10));
    }
    host.until(&mut f.runtime, || {
        waiting.is_finished() && retained.is_finished()
    });
    assert_eq!(result(&mut waiting).unwrap(), 320);
    assert_eq!(result(&mut retained).unwrap(), 320);
    f.runtime.collect_garbage().unwrap();
    assert_eq!(f.runtime.modules().retention_counts(old).runtime_values, 0);
    assert_eq!(
        f.runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert_eq!(f.runtime.gc_stats().objects, baseline.objects);
    assert!(f.runtime.modules().loaded(old).is_none());
    assert!(
        f.runtime
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}
