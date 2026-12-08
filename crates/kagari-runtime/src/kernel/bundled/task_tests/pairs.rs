use kagari_base::cancellation::CancellationToken;
use kagari_exec::exec_types::GeneratedEntry;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::kernel::{
    api::{
        engine::Engine,
        value::{FutureRoot, TaskScopeRoot},
    },
    code::StagedProgram,
    vm::{Argument, Fault, Limits, Value, Vm, driver::DriveStatus},
};

use super::authored_product;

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
    let mut actor = program.runtime(Limits::default());
    let (left, left_done) = actor.pending_scalar::<i32>().unwrap();
    let (right, right_done) = actor.pending_scalar::<i32>().unwrap();
    let (trigger, release) = actor.pending_scalar::<bool>().unwrap();
    let pair = actor
        .submit(deferred, (&left, &right, &trigger), &cancel)
        .unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);

    // `deferred` has constructed its composition, but the right input must
    // still be independently claimable while the composition is cold.
    let thief = actor.submit(take, (&right,), &cancel).unwrap();
    assert!(right_done.complete(7).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert_eq!(thief.outcome().unwrap().result().unwrap(), 7);
    assert!(release.complete(true).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        pair.outcome().unwrap().result().unwrap_err().fault,
        Fault::FutureClaimed
    ));

    // The failed right operand must not have consumed the valid left input.
    let surviving = actor.submit(take, (&left,), &cancel).unwrap();
    assert!(left_done.complete(11).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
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
    let mut actor = program.runtime(Limits::default());
    let (left, left_done) = actor.pending_scalar::<i32>().unwrap();
    let (right, right_done) = actor.pending_scalar::<bool>().unwrap();
    let pair = actor.submit(ordered, (&left, &right), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(right_done.complete(true).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(pair.outcome().is_none());
    assert!(left_done.complete(4).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert_eq!(pair.outcome().unwrap().result().unwrap(), 104);

    for close in [false, true] {
        let scope = actor.task_scope();
        let handle = scope.handle(&mut actor).unwrap();
        let [(a, a_done), (b, b_done), (c, c_done)] =
            [(); 3].map(|()| actor.pending_scalar::<i32>().unwrap());
        let outer = actor
            .submit(scoped, (&handle, &a, &b, &c), &cancel)
            .unwrap();
        assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
        assert!(outer.outcome().is_none());
        if close {
            scope.close(&mut actor).unwrap();
            // Check before a further drive: scope closure retires both levels.
            for endpoint in [a_done, b_done, c_done] {
                assert!(!endpoint.complete(9).unwrap());
            }
            assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
            assert!(
                matches!(&outer.outcome().unwrap().result().unwrap_err().fault,
                Fault::TaskDependency(error) if matches!(error.original.fault, Fault::Cancelled))
            );
        } else {
            assert!(c_done.complete(3).unwrap());
            assert!(b_done.complete(2).unwrap());
            assert!(a_done.complete(1).unwrap());
            assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
            assert_eq!(outer.outcome().unwrap().result().unwrap(), 123);
        }
    }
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
    let mut actor = program.runtime(Limits::default());
    let scope = actor.task_scope();
    let handle = scope.handle(&mut actor).unwrap();
    let [(a, a_done), (b, b_done)] = [(); 2].map(|()| actor.pending_scalar::<i32>().unwrap());
    assert!(matches!(actor.call(transfer, (&handle, &a, &b), &cancel),
        Err(error) if matches!(error.fault, Fault::FutureClaimed)));
    // The later trap does not undo the already accepted pair.
    assert!(a_done.complete(1).unwrap());
    assert!(b_done.complete(2).unwrap());
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);

    let parent = actor.submit(cycle, (&handle,), &cancel).unwrap();
    assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert!(
        matches!(&parent.outcome().unwrap().result().unwrap_err().fault,
        Fault::TaskDependency(cause) if matches!(cause.original.fault, Fault::TaskWaitCycle))
    );
}

#[test]
fn script_try_join_preserves_the_winning_err_origin_and_drains_the_sibling() {
    let cancel = CancellationToken::default();
    let (bindings, product) = authored_product(URI, SOURCE, &cancel);
    let linked = StagedProgram::link_with_bindings(product, bindings, &cancel).unwrap();
    let factory = linked.bind_export("short_circuit").unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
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
    assert_eq!(vm.drive_bounded(128).unwrap(), DriveStatus::Waiting);
    assert!(fail.complete(Value::Scalar(1)).unwrap());
    assert_eq!(vm.drive_bounded(128).unwrap(), DriveStatus::Idle);
    assert!(!a_done.complete(Value::Scalar(10)).unwrap());
    assert!(!b_done.complete(Value::Scalar(20)).unwrap());
    let outcome = parent.outcome().unwrap();
    let Ok(Value::Ref(err)) = outcome.as_ref() else {
        panic!("expected a business Err, not a task failure")
    };
    // SAFETY: the parent outcome owns the original Err and its managed payload.
    unsafe {
        vm.heap.collect(&[]).unwrap();
        let slot = vm.heap.root_slot(err.root()).unwrap();
        assert_eq!(vm.heap.layout_tag(slot), Ok(1));
        let [text] = vm.heap.refs(slot).unwrap() else {
            panic!("Err payload")
        };
        assert_eq!(vm.heap.string(*text), Ok("right failed"));
        let [origin] = vm.heap.error_trace(slot).unwrap().frames.as_ref() else {
            panic!("original Err origin")
        };
        assert!(matches!(origin.function.generated.as_deref(),
            Some(GeneratedEntry::AsyncResume { factory }) if factory.declaration.name() == Some("fail")));
    }
}
