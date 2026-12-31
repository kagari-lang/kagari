#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    api::{
        engine::Engine,
        value::{FutureRoot, TaskScopeRoot},
    },
    code::Published,
    vm::{Argument, Fault, RuntimeLimits, Value, Vm, driver::DriveStatus},
};

use super::authored_product;
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use crate::debugger::{
    DebugCommand, DebugError, DebugEvent, InspectQuery, InspectReply, Page, ThreadState,
};

const URI: &str = "compact-kernel-task-pairs.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-task-pairs.kgr");

#[test]
fn script_join_is_cold_and_checks_both_operands_before_claiming_either() {
    let cancel = CancellationToken::default();
    let (bindings, product) = authored_product(URI, SOURCE, &cancel);
    let program = Engine::new(bindings).link(product, &cancel).unwrap();
    let deferred = program
        .bind_async::<(FutureRoot<i32>, FutureRoot<i32>, FutureRoot<bool>), i32>("deferred")
        .unwrap();
    let take = program
        .bind_async::<(FutureRoot<i32>,), i32>("take")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (left, left_done) = actor.pending::<i32>().unwrap();
    let (right, right_done) = actor.pending::<i32>().unwrap();
    let (trigger, release) = actor.pending::<bool>().unwrap();
    let pair = actor
        .submit_with_cancel(deferred, (&left, &right, &trigger), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);

    // `deferred` has constructed its composition, but the right input must
    // still be independently claimable while the composition is cold.
    let thief = actor.submit_with_cancel(take, (&right,), &cancel).unwrap();
    assert!(right_done.complete(7).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(thief.outcome().unwrap().result().unwrap(), 7);
    assert!(release.complete(true).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(matches!(
        pair.outcome().unwrap().result().unwrap_err().fault,
        Fault::FutureClaimed
    ));

    // The failed right operand must not have consumed the valid left input.
    let surviving = actor.submit_with_cancel(take, (&left,), &cancel).unwrap();
    assert!(left_done.complete(11).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(surviving.outcome().unwrap().result().unwrap(), 11);
}

#[test]
fn script_pair_uses_input_order_and_scope_close_drains_nested_groups() {
    let cancel = CancellationToken::default();
    let (bindings, product) = authored_product(URI, SOURCE, &cancel);
    let program = Engine::new(bindings).link(product, &cancel).unwrap();
    let ordered = program
        .bind_async::<(FutureRoot<i32>, FutureRoot<bool>), i32>("ordered")
        .unwrap();
    let scoped = program
        .bind_async::<(
            TaskScopeRoot,
            FutureRoot<i32>,
            FutureRoot<i32>,
            FutureRoot<i32>,
        ), i32>("scoped")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (left, left_done) = actor.pending::<i32>().unwrap();
    let (right, right_done) = actor.pending::<bool>().unwrap();
    let pair = actor
        .submit_with_cancel(ordered, (&left, &right), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(right_done.complete(true).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(pair.outcome().is_none());
    assert!(left_done.complete(4).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(pair.outcome().unwrap().result().unwrap(), 104);

    for close in [false, true] {
        let scope = actor.task_scope();
        let handle = scope.handle(&mut actor).unwrap();
        let [(a, a_done), (b, b_done), (c, c_done)] =
            [(); 3].map(|()| actor.pending::<i32>().unwrap());
        let outer = actor
            .submit_with_cancel(scoped, (&handle, &a, &b, &c), &cancel)
            .unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(outer.outcome().is_none());
        if close {
            scope.close(&mut actor).unwrap();
            // Check before a further drive: scope closure retires both levels.
            for endpoint in [a_done, b_done, c_done] {
                assert!(!endpoint.complete(9).unwrap());
            }
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            assert!(
                matches!(&outer.outcome().unwrap().result().unwrap_err().fault,
                Fault::TaskDependency(error) if matches!(error.original.fault, Fault::Cancelled))
            );
        } else {
            assert!(c_done.complete(3).unwrap());
            assert!(b_done.complete(2).unwrap());
            assert!(a_done.complete(1).unwrap());
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(outer.outcome().unwrap().result().unwrap(), 123);
        }
    }
}

#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
#[test]
fn debugger_lists_frameless_nested_pairs_and_endpoints_until_scope_exit() {
    let cancel = CancellationToken::default();
    let (bindings, product) = authored_product(URI, SOURCE, &cancel);
    let program = Engine::new(bindings).link(product, &cancel).unwrap();
    let scoped = program
        .bind_async::<(
            TaskScopeRoot,
            FutureRoot<i32>,
            FutureRoot<i32>,
            FutureRoot<i32>,
        ), i32>("scoped")
        .unwrap();
    let take = program
        .bind_async::<(FutureRoot<i32>,), i32>("take")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let [(a, _a), (b, _b), (c, _c), (gate, done)] =
        [(); 4].map(|()| actor.pending::<i32>().unwrap());
    let parent = actor.submit(scoped, (&handle, &a, &b, &c)).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let probe = actor.submit(take, (&gate,)).unwrap();
    let endpoint = actor.listen_debugger();
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || {
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        scope.close(&mut actor).unwrap();
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        actor
    });
    let DebugEvent::Stopped {
        id, thread: active, ..
    } = endpoint.recv().unwrap()
    else {
        panic!()
    };
    let page = Page {
        start: 0,
        count: 10,
    };
    let InspectReply::Threads { total, threads } =
        endpoint.inspect(id, InspectQuery::Threads(page)).unwrap()
    else {
        panic!()
    };
    assert_eq!(total, 7);
    let count = |state| threads.iter().filter(|t| t.state == state).count();
    assert_eq!(count(ThreadState::Pair), 2);
    assert_eq!(count(ThreadState::Endpoint), 3);
    assert_eq!(count(ThreadState::Waiting), 1);
    for t in &threads[1..] {
        let thread = t.id;
        let InspectReply::Stack { total, .. } = endpoint
            .inspect(id, InspectQuery::ThreadStack { thread, page })
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(total, usize::from(t.state == ThreadState::Waiting));
        if total == 0 {
            assert!(matches!(
                endpoint.inspect(
                    id,
                    InspectQuery::ThreadLocals {
                        thread,
                        depth: 0,
                        page
                    }
                ),
                Err(DebugError::Unavailable)
            ));
        }
    }
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    let mut actor = worker.join().unwrap();
    assert!(
        matches!(&parent.outcome().unwrap().result().unwrap_err().fault,
        Fault::TaskDependency(error) if matches!(error.original.fault, Fault::Cancelled))
    );
    assert!(done.complete(9).unwrap());
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || actor.drive_ready().unwrap());
    let DebugEvent::Stopped { id, thread, .. } = endpoint.recv().unwrap() else {
        panic!()
    };
    assert_eq!(thread, active);
    assert!(matches!(
        endpoint.inspect(id, InspectQuery::Threads(page)),
        Ok(InspectReply::Threads { total: 1, .. })
    ));
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    assert_eq!(worker.join().unwrap(), DriveStatus::Idle);
    assert_eq!(probe.outcome().unwrap().result().unwrap(), 9);
}

#[test]
fn pair_admission_claims_before_scope_spawn_returns_and_rejects_task_wait_cycles() {
    let cancel = CancellationToken::default();
    let (bindings, product) = authored_product(URI, SOURCE, &cancel);
    let program = Engine::new(bindings).link(product, &cancel).unwrap();
    let transfer = program
        .bind::<(TaskScopeRoot, FutureRoot<i32>, FutureRoot<i32>), i32>("transfer_check")
        .unwrap();
    let cycle = program
        .bind_async::<(TaskScopeRoot,), i32>("cycle")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let [(a, a_done), (b, b_done)] = [(); 2].map(|()| actor.pending::<i32>().unwrap());
    assert!(
        matches!(actor.call_with_cancel(transfer, (&handle, &a, &b), &cancel),
        Err(error) if matches!(error.fault, Fault::FutureClaimed))
    );
    // The later trap does not undo the already accepted pair.
    assert!(a_done.complete(1).unwrap());
    assert!(b_done.complete(2).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);

    let parent = actor
        .submit_with_cancel(cycle, (&handle,), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(
        matches!(&parent.outcome().unwrap().result().unwrap_err().fault,
        Fault::TaskDependency(cause) if matches!(cause.original.fault, Fault::TaskWaitCycle))
    );
}

#[test]
fn script_try_join_preserves_the_winning_err_payload_and_drains_the_sibling() {
    let cancel = CancellationToken::default();
    let (bindings, product) = authored_product(URI, SOURCE, &cancel);
    let linked = Published::link_with_bindings(product, bindings, &cancel).unwrap();
    let factory = linked.bind_export("short_circuit").unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let [(a, a_done), (b, b_done)] =
        [(); 2].map(|()| vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap());
    let (trigger, fail) = vm.pending_future(Ty::builtin(BuiltinType::Bool)).unwrap();
    let Value::Ref(future) = vm
        .run_named(
            &factory,
            &[
                Argument::Ref(&a),
                Argument::Ref(&b),
                Argument::Ref(&trigger),
            ],
            &cancel,
        )
        .unwrap()
    else {
        panic!("expected a cold script Future")
    };
    let parent = vm.start_task(&future).unwrap();
    drop((a, b, trigger, future));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(fail.complete(Value::Scalar(1)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(!a_done.complete(Value::Scalar(10)).unwrap());
    assert!(!b_done.complete(Value::Scalar(20)).unwrap());
    let outcome = parent.outcome().unwrap();
    let Ok(Value::Ref(err)) = outcome.as_ref() else {
        panic!("expected a business Err, not a task failure")
    };
    // SAFETY: the parent outcome roots the Err and its managed payload.
    unsafe {
        vm.heap.collect(&[]).unwrap();
        let slot = vm.heap.root_slot(err.root()).unwrap();
        assert_eq!(vm.heap.layout_tag(slot), Ok(1));
        let [text] = vm.heap.refs(slot).unwrap() else {
            panic!("Err payload")
        };
        assert_eq!(vm.heap.string(*text), Ok("right failed"));
    }
}
