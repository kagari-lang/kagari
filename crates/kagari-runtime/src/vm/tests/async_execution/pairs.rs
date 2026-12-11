use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::exec_types::GeneratedEntry;
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use rstest::rstest;

use crate::{
    code::NamedEntry,
    task::Completion,
    vm::{
        Argument, Fault, Limits, TypedRoot, Value, Vm,
        driver::{
            DriveStatus,
            join::{ColdJoin, JoinHandle, JoinValue},
        },
    },
};

use super::{compile, link, read_first, run_root};

const URI: &str = "compact-kernel-async-pairs.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-async-pairs.kgr");

#[test]
fn try_join_packs_success_in_input_order_after_right_finishes_first() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, left, right, inspect]) =
        setup(["make_box", "left", "right", "inspect"], &cancel);
    let effects = make_value(&mut vm, &make_box, 0, &cancel);
    let payload = make_value(&mut vm, &make_box, 37, &cancel);
    let (left, complete_left) = left_branch(&mut vm, &left, &effects, &cancel);
    let (right, complete_right) = right_branch(&mut vm, &right, &payload, false, &cancel);
    let pair = vm.start_try_join(ColdJoin::new([&left, &right])).unwrap();
    drop((left, right, payload));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(complete_right.complete_string("ready".into()).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(pair.outcome().is_none());
    // SAFETY: the waiting chain and completed branch output are registered;
    // the group is the only owner of the right branch's returned array.
    unsafe { vm.heap.collect(&[]) }.unwrap();

    assert!(complete_left.complete(Value::Scalar(40)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let output = pair.outcome().unwrap();
    drop(pair);
    // SAFETY: the cached outcome is the only root of the packed Result.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let Ok(JoinValue::Result(root)) = output.as_ref() else {
        panic!("expected a joined Core Result");
    };
    // Bytecode ingress checks the exact Result<(i32, [i32]), String> type;
    // the fixture's match then reads both fields using their verified banks.
    assert!(matches!(
        vm.run_named(&inspect, &[Argument::Ref(root)], &cancel)
            .unwrap(),
        Value::Scalar(4037)
    ));
}

#[rstest]
#[case::first_error(false)]
#[case::parent_cancellation(true)]
fn try_join_retires_only_owned_work_before_publishing(#[case] cancel_parent: bool) {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, read_box, left, right, inspect]) = setup(
        ["make_box", "read_box", "left", "right", "inspect"],
        &cancel,
    );
    let effects = make_value(&mut vm, &make_box, 0, &cancel);
    let (owned, complete_owned) = left_branch(&mut vm, &left, &effects, &cancel);
    let (independent, complete_independent) = left_branch(&mut vm, &left, &effects, &cancel);
    let (right, complete_right) = right_branch(&mut vm, &right, &effects, true, &cancel);
    let independent_task = vm.start_task(&independent).unwrap();
    let pair = vm.start_try_join(ColdJoin::new([&owned, &right])).unwrap();
    drop((owned, independent, right));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);

    assert!(
        complete_right
            .complete_string("right failed".into())
            .unwrap()
    );
    if cancel_parent {
        pair.cancel();
    }
    // Left would also return Err, but the parent must not wait for it to finish.
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(!complete_owned.complete(Value::Scalar(0)).unwrap());
    assert!(independent_task.outcome().is_none());
    assert_eq!(read_first(&mut vm, &read_box, &effects, &cancel), 0);
    if cancel_parent {
        let outcome = pair.outcome().unwrap();
        assert!(matches!(outcome.as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled)));
    } else {
        // SAFETY: only the pair's cached outcome keeps the winning Err live.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_error(
            &mut vm,
            &inspect,
            &pair,
            "right failed",
            "right",
            "Err(text)",
            &cancel,
        );
    }

    assert!(complete_independent.complete(Value::Scalar(5)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        independent_task.outcome().unwrap().as_ref(),
        Ok(Value::Ref(_))
    ));
    assert_eq!(read_first(&mut vm, &read_box, &effects, &cancel), 1);
}

#[test]
fn try_join_releases_an_earlier_success_when_the_other_branch_fails() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, left, right, inspect]) =
        setup(["make_box", "left", "right", "inspect"], &cancel);
    vm.heap.set_min_gc_threshold(usize::MAX);
    let effects = make_value(&mut vm, &make_box, 0, &cancel);
    let payload = make_value(&mut vm, &make_box, 37, &cancel);
    let payload_slot = vm.heap.root_slot(payload.root()).unwrap();
    let (left, complete_left) = left_branch(&mut vm, &left, &effects, &cancel);
    let (right, complete_right) = right_branch(&mut vm, &right, &payload, false, &cancel);
    let pair = vm.start_try_join(ColdJoin::new([&left, &right])).unwrap();
    drop((left, right, payload));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(complete_right.complete_string("ready".into()).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    // SAFETY: no collection has reclaimed this slot. The group holds the only
    // remaining root path to the already-completed branch's boxed success.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(marked.is_marked(payload_slot)))
    }
    .unwrap();
    assert!(pair.outcome().is_none());

    assert!(complete_left.complete(Value::Scalar(0)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    // SAFETY: the first collection kept the slot alive, and pacing is disabled.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(!marked.is_marked(payload_slot)))
    }
    .unwrap();
    assert_error(
        &mut vm,
        &inspect,
        &pair,
        "left",
        "left",
        "Err(\"left\")",
        &cancel,
    );
}

#[test]
fn try_join_rejects_mismatched_errors_before_claiming_either_future() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, left, other_error]) =
        setup(["make_box", "left", "other_error"], &cancel);
    let effects = make_value(&mut vm, &make_box, 0, &cancel);
    let (left, complete_left) = left_branch(&mut vm, &left, &effects, &cancel);
    let right = run_root(&mut vm, &other_error, &[], &cancel);
    assert!(matches!(
        vm.start_try_join(ColdJoin::new([&left, &right])),
        Err(Fault::InvalidEntry)
    ));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);

    // The same operands are still cold. Plain join observes the right Err as
    // data and does not end or retire the pending left branch.
    let pair = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(pair.outcome().is_none());
    assert!(complete_left.complete(Value::Scalar(6)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let outcome = pair.outcome().unwrap();
    let Ok(JoinValue::Pair([Value::Ref(left), Value::Ref(right)])) = outcome.as_ref() else {
        panic!("plain join returns both Result values");
    };
    // SAFETY: the cached pair roots both Results in this heap.
    unsafe {
        let left = vm.heap.root_slot(left.root()).unwrap();
        let right = vm.heap.root_slot(right.root()).unwrap();
        assert_eq!(vm.heap.layout_tag(left), Ok(0));
        assert_eq!(vm.heap.scalars(left).unwrap(), &[6]);
        assert_eq!(vm.heap.layout_tag(right), Ok(1));
        assert_eq!(vm.heap.scalars(right).unwrap(), &[17]);
    }
}

fn setup<const N: usize>(names: [&str; N], cancel: &CancellationToken) -> (Vm, [NamedEntry; N]) {
    let (image, entries) = link(compile(URI, SOURCE, OptLevel::None, cancel), names, cancel);
    (Vm::dedicated(image.image, Limits::default()), entries)
}

fn make_value(
    vm: &mut Vm,
    make_box: &NamedEntry,
    value: u64,
    cancel: &CancellationToken,
) -> TypedRoot {
    run_root(vm, make_box, &[Argument::Scalar(value)], cancel)
}

fn left_branch(
    vm: &mut Vm,
    entry: &NamedEntry,
    effects: &TypedRoot,
    cancel: &CancellationToken,
) -> (TypedRoot, Completion) {
    let (pending, complete) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        vm,
        entry,
        &[Argument::Ref(&pending), Argument::Ref(effects)],
        cancel,
    );
    (future, complete)
}

fn right_branch(
    vm: &mut Vm,
    entry: &NamedEntry,
    payload: &TypedRoot,
    fail: bool,
    cancel: &CancellationToken,
) -> (TypedRoot, Completion) {
    let (pending, complete) = vm.pending_future(Ty::builtin(BuiltinType::String)).unwrap();
    let future = run_root(
        vm,
        entry,
        &[
            Argument::Ref(&pending),
            Argument::Ref(payload),
            Argument::Scalar(u64::from(fail)),
        ],
        cancel,
    );
    (future, complete)
}

fn assert_error(
    vm: &mut Vm,
    inspect: &NamedEntry,
    pair: &JoinHandle,
    expected: &str,
    branch: &str,
    expression: &str,
    cancel: &CancellationToken,
) {
    let outcome = pair.outcome().unwrap();
    let Ok(JoinValue::Result(result)) = outcome.as_ref() else {
        panic!("a business Err must not become an execution fault");
    };
    assert!(matches!(
        vm.run_named(inspect, &[Argument::Ref(result)], cancel).unwrap(),
        Value::Scalar(bits) if bits as i64 == -1
    ));
    let slot = vm.heap.root_slot(result.root()).unwrap();
    // SAFETY: the published root retains the selected Err and its payload.
    let trace = unsafe {
        assert_eq!(vm.heap.layout_tag(slot), Ok(1));
        let [message] = vm.heap.refs(slot).unwrap() else {
            panic!("expected an Err with a String payload");
        };
        assert_eq!(vm.heap.string(*message), Ok(expected));
        Arc::clone(vm.heap.error_trace(slot).unwrap())
    };
    let [frame] = trace.frames.as_ref() else {
        panic!("the trace must come only from the original branch");
    };
    assert!(matches!(frame.function.generated.as_deref(),
        Some(GeneratedEntry::AsyncResume { factory }) if factory.declaration.name() == Some(branch)));
    let source = frame.source.as_ref().unwrap();
    assert!(source.uri.ends_with(URI));
    assert_eq!(
        &SOURCE[source.span.start as usize..source.span.end as usize],
        expression
    );
}
