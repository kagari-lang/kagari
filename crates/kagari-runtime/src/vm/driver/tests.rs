use std::{
    sync::{Arc, Weak, mpsc},
    thread,
    time::Duration,
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_mir::passes::OptLevel;
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use rstest::rstest;

use crate::{
    code::{
        NamedEntry, Published,
        tests::{add_body, calling_product, empty_product, i32_constant, verify},
    },
    heap::{GcHeap, storage::StringBuilder},
    vm::{
        Argument, CallFrame, Fault, InstructionObserver, ReturnTo, RuntimeLimits, TypedRoot, Value,
        Vm,
        publication::SharedProgram,
        scratch::Scratch,
        tests::{
            async_execution::{compile_control, compile_parking},
            function, link_core_fixture,
        },
        watchdog::Watch,
    },
};

use super::{
    ColdFuture, DriveStatus, MAX_ACTIVE_TASKS, Phase, ReadyQueue, SliceOutcome, Task, TaskHandle,
    TaskOrigin, TaskOutput, TaskRuntime, TaskScope, join::ColdJoin,
};

// Raw VM tests observe the published Value without an actor-side decoder.
impl Vm {
    pub(crate) fn start_task(&mut self, future: &TypedRoot) -> Result<TaskHandle, Fault> {
        self.admit_task(future, None, TaskOutput::Detached)
    }

    pub(crate) fn start_scoped_task(
        &mut self,
        scope: &TaskScope,
        future: &TypedRoot,
    ) -> Result<TaskHandle, Fault> {
        self.admit_task(future, Some(scope), TaskOutput::Detached)
    }
}

fn admit_cold_key(
    runtime: &mut TaskRuntime,
    heap: &mut GcHeap,
    scope: &TaskScope,
    origin: &TaskOrigin,
) -> TaskHandle {
    let slot = heap.alloc_leaf(0, &[]).unwrap();
    // SAFETY: the fresh key belongs to this heap and cannot yet be collected.
    let root = unsafe { heap.root(slot) }.unwrap();
    // These tests exercise the scheduler only, not script Future ingress.
    let phase = Phase::Cold(ColdFuture { slot, _root: root });
    runtime
        .admit(phase, origin.clone(), Some(scope), TaskOutput::Detached)
        .unwrap()
}

fn test_origin() -> TaskOrigin {
    let mut product = empty_product("test-task-origin");
    let body = add_body(&mut product, "task", Ty::builtin(BuiltinType::Unit));
    TaskOrigin {
        image_id: 0,
        epoch: 0,
        callable: Arc::new(product.functions.swap_remove(body).identity),
    }
}

fn reservation_vm() -> Vm {
    let cancel = CancellationToken::default();
    let staged = Published::link(verify(calling_product(i32_constant(0), false)), &cancel).unwrap();
    Vm::dedicated(staged.revision, RuntimeLimits::default())
}

fn reservation_future(vm: &mut Vm) -> TypedRoot {
    // These witnesses exercise admission and cancellation before dispatch;
    // use a verified Unit body with no captures to supply the heap entry.
    let body = vm
        .view
        .revision
        .body_index(vm.view.revision.entry().unwrap())
        .unwrap();
    let ty = Ty::native_object(NominalTy {
        declaration: future_declaration(),
        arguments: vec![Ty::builtin(BuiltinType::Unit)],
        associated_types: Default::default(),
    });
    // SAFETY: the exact body takes neither ref nor scalar captures, and
    // neither allocation nor root registration can collect here.
    let root = unsafe {
        let slot = vm
            .heap
            .alloc_script_future(vm.view.revision.code.resolved(body).capture(), &[], &[])
            .unwrap();
        vm.heap.root(slot).unwrap()
    };
    TypedRoot { ty, root }
}

#[test]
fn closing_scope_clears_queued_work_but_keeps_siblings_and_cached_aliases() {
    let cancel = CancellationToken::default();
    let staged = Published::link(verify(empty_product("scope-close")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let owner = vm.open_task_scope();
    let sibling = vm.open_task_scope();
    let runtime = vm.tasks.as_mut().unwrap();
    let heap = &mut vm.heap;
    let origin = test_origin();
    let completed = admit_cold_key(runtime, heap, &owner, &origin);
    let completed_id = runtime.ready.pop().unwrap();
    let mut retired = runtime.tasks.remove(&completed_id).unwrap();
    retired.finish(heap, runtime, Ok(Value::Scalar(17)));
    let alias = completed.clone();
    let original = completed.outcome().unwrap();
    drop(completed);

    let owned = admit_cold_key(runtime, heap, &owner, &origin);
    let survivor = admit_cold_key(runtime, heap, &sibling, &origin);
    let queued = admit_cold_key(runtime, heap, &owner, &origin);
    assert_eq!(runtime.status(), DriveStatus::Runnable);
    let mut foreign = TaskRuntime::default();
    assert!(matches!(
        foreign.close_scope(&owner, heap),
        Err(Fault::InvalidEntry)
    ));
    assert!(owned.outcome().is_none());

    vm.close_task_scope(&owner).unwrap();
    let runtime = vm.tasks.as_mut().unwrap();
    assert_eq!(runtime.tasks.len(), 1);
    for task in [owned, queued] {
        assert!(
            matches!(task.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
        );
    }
    assert!(survivor.outcome().is_none());
    assert!(Arc::ptr_eq(&alias.outcome().unwrap(), &original));
    vm.close_task_scope(&owner).unwrap();
    let (pending, _completion) = vm.pending_future(Ty::builtin(BuiltinType::Unit)).unwrap();
    assert!(matches!(
        vm.start_scoped_task(&owner, &pending),
        Err(Fault::Cancelled)
    ));
    let runtime = vm.tasks.as_mut().unwrap();
    assert_eq!(runtime.status(), DriveStatus::Runnable);
    let id = runtime.ready.pop().unwrap();
    runtime.tasks[&id].ticket.park();
    assert_eq!(runtime.status(), DriveStatus::Waiting);
    drop(sibling);
    assert_eq!(runtime.ready.pop(), Some(id));
    assert!(matches!(survivor.check(), Err(Fault::Cancelled)));
    assert!(
        runtime.ready.pop().is_none(),
        "closed tasks left stale tickets"
    );
}

#[test]
fn active_task_cap_leaves_rejected_future_cold_and_scope_close_releases_capacity() {
    let mut vm = reservation_vm();
    let owner = vm.open_task_scope();
    let owned = reservation_future(&mut vm);
    let owned_slot = vm.heap.root_slot(owned.root()).unwrap();
    vm.start_scoped_task(&owner, &owned).unwrap();
    for _ in 1..MAX_ACTIVE_TASKS {
        let future = reservation_future(&mut vm);
        vm.start_task(&future).unwrap();
    }
    let retry = reservation_future(&mut vm);
    assert!(matches!(
        vm.start_task(&retry),
        Err(Fault::AllocationFailure)
    ));
    let retry_slot = vm.heap.root_slot(retry.root()).unwrap();
    // SAFETY: both slots have live same-heap roots throughout the check.
    unsafe {
        assert!(vm.heap.script_future(retry_slot).is_some());
        assert!(vm.heap.queued_script_future(owned_slot).is_some());
    }
    vm.close_task_scope(&owner).unwrap();
    let second = reservation_future(&mut vm);
    let second_slot = vm.heap.root_slot(second.root()).unwrap();
    assert!(matches!(
        vm.start_join(ColdJoin::new([&retry, &second])),
        Err(Fault::AllocationFailure)
    ));
    // SAFETY: the roots are live. One free slot cannot partially admit a pair.
    unsafe {
        assert!(vm.heap.script_future(retry_slot).is_some());
        assert!(vm.heap.script_future(second_slot).is_some());
    }
    vm.start_task(&retry).unwrap();
    // SAFETY: the alias still owns the Future object, but not its metadata.
    unsafe {
        assert!(vm.heap.script_future(owned_slot).is_none());
        assert!(vm.heap.queued_script_future(owned_slot).is_none());
    }
}

#[test]
fn pair_admission_does_not_claim_an_operand_on_alias_or_consumed_peer() {
    let mut vm = reservation_vm();
    let left = reservation_future(&mut vm);
    let right = reservation_future(&mut vm);
    let duplicate = ColdJoin::new([&left, &left]);
    let consumed_peer = ColdJoin::new([&left, &right]);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(vm.start_join(duplicate), Err(Fault::InvalidEntry)));

    // Admitting an operand after constructing the pair is legal. Starting the
    // pair only after it has run must fail without reserving the other input.
    let task = vm.start_task(&right).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(task.outcome().unwrap().as_ref(), Ok(Value::Unit)));
    assert!(matches!(
        vm.start_join(consumed_peer),
        Err(Fault::InvalidEntry)
    ));
    let remaining = vm.start_task(&left).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        remaining.outcome().unwrap().as_ref(),
        Ok(Value::Unit)
    ));
}

#[test]
fn dropping_join_owner_retires_queued_claims() {
    let mut vm = reservation_vm();
    let futures = [(), ()].map(|()| reservation_future(&mut vm));
    let joined = vm.start_join(ColdJoin::new(futures.each_ref())).unwrap();
    // Drop ownership before either queued Future is entered.
    assert!(joined.outcome().is_none());
    drop(joined);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    for future in futures {
        let slot = vm.heap.root_slot(future.root()).unwrap();
        // SAFETY: the original root outlives the reservation and lookup.
        assert!(unsafe { vm.heap.queued_script_future(slot) }.is_none());
        assert!(matches!(vm.start_task(&future), Err(Fault::InvalidEntry)));
    }
}

#[test]
fn cancellation_before_entry_discards_the_reservation_but_keeps_the_origin() {
    let mut vm = reservation_vm();
    let future = reservation_future(&mut vm);
    let slot = vm.heap.root_slot(future.root()).unwrap();
    // SAFETY: the Future is live through the typed root.
    let lease = unsafe { vm.heap.script_future(slot) }.unwrap();
    let owners = Arc::strong_count(&lease.body.unit);
    let task = vm.start_task(&future).unwrap();
    assert_eq!(Arc::strong_count(&lease.body.unit), owners);
    assert_eq!(task.admission_origin().image_id, lease.image_id());
    assert_eq!(task.admission_origin().epoch, lease.descriptors.epoch());
    assert_eq!(
        task.admission_origin().callable,
        lease.body.function().symbols.function
    );
    assert!(matches!(vm.start_task(&future), Err(Fault::InvalidEntry)));
    task.cancel();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(
        matches!(task.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
    );
    // SAFETY: the retained alias is live but must not be claimable again.
    unsafe {
        assert!(vm.heap.script_future(slot).is_none());
        assert!(vm.heap.queued_script_future(slot).is_none());
    }
    assert_eq!(
        task.admission_origin().callable,
        lease.body.function().symbols.function
    );
    assert_eq!(Arc::strong_count(&lease.body.unit), owners - 1);
}

#[rstest]
#[case::debug(OptLevel::Debug)]
#[case::release(OptLevel::Release)]
fn parked_watch_reads_saved_pc_and_returns_an_independent_reference_root(#[case] level: OptLevel) {
    let cancel = CancellationToken::default();
    let staged = link_core_fixture(compile_parking(level, &cancel), &cancel);
    let watched = staged.bind_export("watched").unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let owner = vm.open_task_scope();
    let (gate, _completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let mut builder = StringBuilder::new(5).unwrap();
    builder.push("saved");
    let text = vm.heap.finish_string(builder).unwrap();
    // SAFETY: this dynamic string is fresh and belongs to this actor.
    let text = TypedRoot {
        ty: Ty::builtin(BuiltinType::String),
        root: unsafe { vm.heap.root(text) }.unwrap(),
    };
    let Value::Ref(future) = vm
        .run_named(
            &watched,
            &[
                Argument::Ref(&gate),
                Argument::Ref(&text),
                Argument::Scalar(37),
            ],
            &cancel,
        )
        .unwrap()
    else {
        panic!("expected the cold watch fixture");
    };
    let task = vm.start_scoped_task(&owner, &future).unwrap();
    drop((gate, future));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    let location = vm.parked_location(&task, 0).unwrap();
    let factory = vm
        .view
        .revision
        .body_index(vm.view.revision.resolve_named(&watched).unwrap())
        .unwrap();
    let lease = vm.view.revision.code.resolved(factory).child(location.body);
    let body = lease.body.function();
    assert_eq!(body.instruction(location.pc).opcode(), Opcode::Await);
    let key = vm.heap.root_slot(text.root()).unwrap();
    drop(text);
    // SAFETY: the key was rooted until this sweep, Scratch is idle, and the
    // parked chain has registered its roots. The key is not used after sweep.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert_eq!(marked.is_marked(key), level == OptLevel::Debug);
        })
    }
    .unwrap();
    assert_eq!(
        vm.watch_parked(&task, 0, "count").unwrap().scalar::<i32>(),
        (level == OptLevel::Debug).then_some(37)
    );
    assert!(
        vm.watch_parked(&task, 0, "not_here")
            .unwrap()
            .ty()
            .is_none()
    );
    assert!(vm.watch_parked(&task, 1, "text").unwrap().ty().is_none());
    let watch = vm.watch_parked(&task, 0, "text").unwrap();
    vm.close_task_scope(&owner).unwrap();
    assert!(vm.watch_parked(&task, 0, "text").unwrap().ty().is_none());
    if level == OptLevel::Release {
        assert!(
            watch.ty().is_none(),
            "unused parameter must not have a stale watch"
        );
        return;
    }
    let root = watch.root().expect("watch-only ref was not retained");
    // SAFETY: the watch root alone keeps the dynamic string after scope close.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let saved = vm.heap.root_slot(root.root()).unwrap();
    // SAFETY: the independently acquired root keeps the string readable.
    assert_eq!(unsafe { vm.heap.string(saved) }, Ok("saved"));
}

#[test]
fn terminal_result_root_survives_collection_only_through_cached_aliases() {
    let mut heap = GcHeap::new();
    let slot = heap.alloc_leaf(0, &[37]).unwrap();
    // SAFETY: the slot is freshly allocated in this heap.
    let root = unsafe { heap.root(slot) }.unwrap();
    let task = TaskHandle::new(test_origin(), Weak::new());
    let ready = ReadyQueue::default();
    let waiter = ready.admit(1).unwrap();
    assert_eq!(ready.pop(), Some(1));
    let _registration = task.wait().register(&waiter).unwrap();
    waiter.park();
    let alias = task.clone();
    task.publish(Ok(Value::Ref(TypedRoot {
        ty: Ty::builtin(BuiltinType::I32),
        root,
    })));
    assert_eq!(ready.pop(), Some(1));
    waiter.retire();
    let shared = alias.outcome().unwrap();
    assert!(Arc::ptr_eq(&shared, &task.outcome().unwrap()));
    drop(task);
    drop(alias);
    // SAFETY: there are no directly running VM edges and the cache is rooted.
    unsafe { heap.collect(&[]) }.unwrap();
    let Ok(Value::Ref(result)) = shared.as_ref() else {
        panic!("expected rooted result")
    };
    assert_eq!(heap.root_slot(result.root()), Ok(slot));
    // SAFETY: the result's root keeps this object readable.
    assert_eq!(unsafe { heap.scalars(slot) }, Ok(&[37][..]));
    drop(shared);
    // SAFETY: this key is live through the weak callback, which never saves it.
    unsafe { heap.collect_with_weak(&[], |marked| assert!(!marked.is_marked(slot))) }.unwrap();
}

#[test]
fn cancel_before_terminal_publication_disposes_success() {
    let task = TaskHandle::new(test_origin(), Weak::new());
    let alias = task.clone();
    task.cancel();
    task.publish(Ok(Value::Scalar(1)));
    assert!(
        matches!(alias.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
    );
}

#[test]
fn scope_drop_only_cancels_success_not_yet_published() {
    let mut vm = reservation_vm();
    let scope = vm.open_task_scope();
    let [published, unpublished] = [(), ()].map(|()| {
        let future = reservation_future(&mut vm);
        vm.start_scoped_task(&scope, &future).unwrap()
    });

    let mut completed = take_next_task(&mut vm);
    let mut terminal = take_next_task(&mut vm);
    let mut run = |task: &mut Task| {
        let SliceOutcome::Terminal(outcome @ Ok(Value::Unit)) = task.run(
            &mut vm,
            false,
            None,
            None,
            None::<&mut InstructionObserver<'_>>,
        ) else {
            panic!("expected terminal success before publication");
        };
        outcome
    };
    let first = run(&mut completed);
    let second = run(&mut terminal);
    completed.finish(&mut vm.heap, vm.tasks.as_deref_mut().unwrap(), first);
    let original = published.outcome().unwrap();
    assert!(matches!(original.as_ref(), Ok(Value::Unit)));
    assert!(unpublished.outcome().is_none());

    // Keep the completed task alive as if scope drop raced with cleanup just
    // after publication.
    drop_scope_off_thread(scope);
    assert!(published.check().is_ok());
    assert!(Arc::ptr_eq(&original, &published.outcome().unwrap()));
    assert!(matches!(unpublished.check(), Err(Fault::Cancelled)));
    assert!(unpublished.outcome().is_none());
    terminal.finish(&mut vm.heap, vm.tasks.as_deref_mut().unwrap(), second);
    drop(completed);
    let outcome = unpublished.outcome().unwrap();
    let error = outcome.as_ref().as_ref().err().unwrap();
    assert!(matches!(error.fault, Fault::Cancelled));
    let location = error.location.as_ref().unwrap();
    assert_eq!(location.image_id, unpublished.admission_origin().image_id);
    assert_eq!(location.function, unpublished.admission_origin().callable);
    let body = vm.view.revision.code.body(location.body).unwrap();
    assert_eq!(body.instruction(location.pc).opcode(), Opcode::ReturnUnit);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
}

enum Interruption {
    Task,
    Scope,
    Watchdog,
}

#[rstest]
#[case::handle(Interruption::Task)]
#[case::cross_thread_scope_drop(Interruption::Scope)]
#[case::watchdog(Interruption::Watchdog)]
fn initializer_cancellation_policy_preserves_terminal_arbitration(#[case] source: Interruption) {
    let cancel = CancellationToken::default();
    let product = compile_control(&cancel);
    let (definition, counted) = function(&product, "counted");
    let staged = link_core_fixture(product, &cancel);
    let counted = staged
        .revision
        .body_index(staged.function_ref(&counted).unwrap())
        .unwrap();
    let factory = staged.bind_export("read_total").unwrap();
    let shared = Arc::new(SharedProgram::new(staged));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut sibling = Vm::actor(shared, RuntimeLimits::default());
    let sibling_future = make_static_reader(&mut sibling, &factory, &cancel);
    let sibling_task = sibling.start_task(&sibling_future).unwrap();
    let future = make_static_reader(&mut vm, &factory, &cancel);
    let mut scope = matches!(source, Interruption::Scope).then(|| vm.open_task_scope());
    let handle = match &scope {
        Some(scope) => vm.start_scoped_task(scope, &future).unwrap(),
        None => vm.start_task(&future).unwrap(),
    };

    let (watch, mut timer) = match source {
        Interruption::Watchdog => {
            let (watch, timer) = Watch::arm();
            (Some(watch), Some(timer))
        }
        _ => (None, None),
    };
    let mut task = take_next_task(&mut vm);
    let mut checkpoint = None;
    let observe = |_: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        if checkpoint.is_some()
            || frame.body != counted
            || !matches!(
                op,
                Opcode::JumpBack | Opcode::JumpBackLong | Opcode::ForLoopI32
            )
        {
            return;
        }
        let slot = scratch
            .frames
            .iter()
            .find_map(|frame| match frame.destination() {
                ReturnTo::Static(slot) => Some(slot),
                ReturnTo::Caller(_) => None,
            })
            .expect("counted loop must be inside an admitted initializer");
        checkpoint = Some((slot, frame.pc));
        if let Some(timer) = timer.take() {
            // Gate expiration on this exact instruction, not admission or
            // timing assumptions about how fast the interpreter reaches it.
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(10));
                timer.expire();
            })
            .join()
            .unwrap();
        } else if let Some(scope) = scope.take() {
            drop_scope_off_thread(scope);
        } else {
            thread::scope(|worker| worker.spawn(|| handle.cancel()).join().unwrap());
        }
    };
    // Enabled checks fail inside the initializer. Disabled checks let it finish;
    // the Task still arbitrates an explicit cancellation at publication.
    let SliceOutcome::Terminal(outcome) =
        task.run(&mut vm, false, None, watch.as_ref(), Some(observe))
    else {
        panic!("initializer must not park");
    };
    if watch.is_some() {
        assert!(handle.check().is_ok());
    }
    let (slot, site) = checkpoint.expect("did not reach the initializer loop back edge");
    let pc = vm.view.revision.code.body(counted).unwrap().word_pc(site);
    task.finish(&mut vm.heap, vm.tasks.as_deref_mut().unwrap(), outcome);
    drop(task);
    let outcome = handle.outcome().unwrap();
    if !EXECUTION_CANCELLATION {
        if watch.is_some() {
            assert!(matches!(outcome.as_ref(), Ok(Value::Scalar(119))));
        } else {
            assert!(
                matches!(outcome.as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
            );
        }
        // Terminal arbitration still cancels the Task, but the completed
        // initializer is not poisoned when execution checks are disabled.
        let future = make_static_reader(&mut vm, &factory, &cancel);
        let retry = vm.start_task(&future).unwrap();
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert!(matches!(
            retry.outcome().unwrap().as_ref(),
            Ok(Value::Scalar(119))
        ));
        assert_eq!(sibling.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert!(matches!(
            sibling_task.outcome().unwrap().as_ref(),
            Ok(Value::Scalar(119))
        ));
        return;
    }
    let Err(error) = outcome.as_ref() else {
        panic!("expected cancellation, not successful initialization");
    };
    assert!(matches!(error.fault, Fault::Cancelled));
    let location = error.location.as_ref().unwrap();
    // Diagnostics use the definition ordinal, even when generated bodies
    // make it differ from the ordinary dispatch slot.
    assert_eq!(
        (location.body.index() as usize, location.pc),
        (definition.index(), pc)
    );

    let future = make_static_reader(&mut vm, &factory, &cancel);
    let retry = vm.start_task(&future).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let outcome = retry.outcome().unwrap();
    let Err(error) = outcome.as_ref() else {
        panic!("initializer failure must remain sticky");
    };
    let Fault::StaticFailed {
        slot: failed,
        failure,
    } = &error.fault
    else {
        panic!("expected StaticFailed, got {error:?}");
    };
    assert_eq!(*failed, slot);
    assert_eq!(failure.to_string(), Fault::Cancelled.to_string());
    let failed_at = failure.location.as_ref().unwrap();
    assert_eq!(
        (failed_at.image_id, failed_at.body, failed_at.pc),
        (location.image_id, location.body, pc)
    );

    assert_eq!(sibling.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        sibling_task.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(119))
    ));
}

fn take_next_task(vm: &mut Vm) -> Task {
    let runtime = vm.tasks.as_mut().unwrap();
    let id = runtime.ready.pop().unwrap();
    runtime.tasks.remove(&id).unwrap()
}

fn drop_scope_off_thread(scope: TaskScope) {
    let (complete, dropped) = mpsc::channel();
    let worker = thread::spawn(move || {
        drop(scope);
        complete.send(()).unwrap();
    });
    dropped
        .recv_timeout(Duration::from_secs(10))
        .expect("scope drop did not finish off-thread");
    worker.join().unwrap();
}

fn make_static_reader(vm: &mut Vm, factory: &NamedEntry, cancel: &CancellationToken) -> TypedRoot {
    let Value::Ref(future) = vm.run_named(factory, &[], cancel).unwrap() else {
        panic!("expected a cold read_total Future");
    };
    future
}

#[cfg(all(not(target_family = "wasm"), not(miri)))]
mod native_return {
    use std::sync::Arc;

    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::word::{Opcode, Operands};
    use kagari_exec::{
        abi::{
            native::NativeCodeOwner,
            native_call::JIT_STATUS_OK,
            representation::{SlotType, ValueType},
        },
        ids::FunctionRef,
        jit::{
            Home::Scalar, JitBlock, JitBody, JitEntry, JitImage, JitInstruction, JitSlot,
            JitTargets, JitVmCtx, NativeSsa, ScalarTerminator,
        },
    };
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::{
        code::{
            Published,
            tests::{add_body, emit, empty_product, verify},
        },
        compact::jit::{JitMode, JitPreparation, JitPreparationConfig, JitPreparationError},
        vm::{Fault, InstructionObserver, RuntimeLimits, Value, Vm, driver::SliceOutcome},
    };

    use super::{DriveStatus, take_next_task};

    #[derive(Debug)]
    struct ReturnShim;

    impl NativeCodeOwner for ReturnShim {}

    // SAFETY: the shim implements only the exact zero-argument Unit body checked
    // below. It records the verified return PC, and no panic crosses its entry ABI.
    unsafe impl JitPreparation for ReturnShim {
        fn prepare(
            &self,
            bodies: &[Option<JitBody>],
            _targets: JitTargets,
            _cancel: &CancellationToken,
        ) -> Result<JitImage, JitPreparationError> {
            let projected = bodies[0].as_ref();
            let expected = JitBody {
                scalar_receiver: false,
                group_result: None,
                // No projected direct or interface consumer requires a leaf export.
                export_leaf: None,
                ssa: NativeSsa {
                    origin: Some(0),
                    homes: Box::new([Scalar(0)]),
                    ..NativeSsa::default()
                },
                overflow: Default::default(),
                slots: vec![ValueType::I32],
                param_count: 0,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![JitInstruction::Constant { dst: 0, bits: 7 }],
                    terminator: ScalarTerminator::Return {
                        pc: 1,
                        value: JitSlot::Empty,
                    },
                }],
            };
            assert_eq!(projected, Some(&expected));
            assert_eq!(bodies.len(), 1);
            // SAFETY: the constant only writes a dead local. The leaf shim
            // records the distinct ReturnUnit PC without a helper.
            let entry = unsafe { JitEntry::new(return_unit, 16 * 1024, 0) };
            // SAFETY: the sole entry has the verified body's index and the code
            // is statically linked for the lifetime of this owner.
            Ok(unsafe { JitImage::new(vec![Some(entry)], Arc::new(ReturnShim)) })
        }
    }

    unsafe extern "C" fn return_unit(ctx: *mut JitVmCtx, _: *const u64, _: *mut u64) -> i32 {
        // SAFETY: Runtime supplies an exclusive live invocation.
        let ctx = unsafe { &mut *ctx };
        ctx.return_pc = 1;
        JIT_STATUS_OK
    }

    #[test]
    fn cancellation_after_native_return_reports_the_return_before_publication() {
        let cancel = CancellationToken::default();
        let mut draft = empty_product("native-return-publication");
        let main = add_body(&mut draft, "main", Ty::builtin(BuiltinType::Unit));
        let body = &mut draft.functions[main];
        draft.entry = Some(FunctionRef::new(main));
        body.scalars
            .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 7 });
        emit(body, Opcode::ReturnUnit, Operands::None);
        let jit = JitPreparationConfig::new(JitMode::Eager, Arc::new(ReturnShim), true);
        let staged =
            Published::link_initial(verify(draft), Default::default(), &jit, &cancel).unwrap();
        let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
        let (handle, _) = vm.start_entry(&cancel).unwrap();
        let mut task = take_next_task(&mut vm);
        let SliceOutcome::Terminal(outcome @ Ok(Value::Unit)) = task.run(
            &mut vm,
            true,
            None,
            None,
            None::<&mut InstructionObserver<'_>>,
        ) else {
            panic!("native root did not complete before publication");
        };
        assert_eq!(vm.jit_entries(), 1);
        assert!(handle.outcome().is_none());
        handle.cancel();
        task.finish(&mut vm.heap, vm.tasks.as_deref_mut().unwrap(), outcome);
        let outcome = handle.outcome().unwrap();
        let Err(error) = outcome.as_ref() else {
            panic!("cancellation must win before publication");
        };
        assert!(matches!(error.fault, Fault::Cancelled));
        let location = error.location.as_ref().unwrap();
        assert_eq!(location.image_id, handle.admission_origin().image_id);
        assert_eq!(location.function, handle.admission_origin().callable);
        assert_eq!(location.pc, 1);
        assert_eq!(
            vm.view
                .revision
                .code
                .body(location.body)
                .unwrap()
                .instruction(location.pc)
                .opcode(),
            Opcode::ReturnUnit
        );
        drop(task);
        let (retry, _) = vm.start_entry(&cancel).unwrap();
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert!(matches!(retry.outcome().unwrap().as_ref(), Ok(Value::Unit)));
        assert_eq!(vm.jit_entries(), 2);
    }
}
