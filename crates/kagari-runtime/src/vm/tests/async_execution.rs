mod debug_shadowing;
mod debugger;
mod never;
mod pairs;
mod tasks;

use std::{
    sync::{Arc, mpsc},
    task::{Wake, Waker},
    thread,
    time::Duration,
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact, program::CompactProgram, verify::VerifiedCompactProgram, wire,
    word::Opcode,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    exec_types::{ClosureKind, GeneratedEntry},
    ids::FunctionRef,
};
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use rstest::rstest;

use crate::{
    code::{NamedEntry, StagedProgram},
    vm::{
        Argument, Execution, Fault, FaultOrigin, Limits, RunOutcome, TypedRoot, Value, Vm,
        driver::{
            DriveStatus, TaskHandle,
            join::{ColdJoin, JoinValue},
        },
        parking::ParkedChain,
        publication::SharedProgram,
        scratch::Scratch,
    },
};

use super::{function, link_core_fixture};

const ASYNC: &str = include_str!("../../../tests/fixtures/compact-kernel-async.kgr");
const BUDGET: &str = include_str!("../../../tests/fixtures/compact-kernel-async-budget.kgr");
const REFS: &str = include_str!("../../../tests/fixtures/compact-kernel-async-refs.kgr");
const RELOAD: &str = include_str!("../../../tests/fixtures/compact-kernel-async-reload.kgr");
const RELOAD_URI: &str = "compact-kernel-async-reload.kgr";

#[test]
fn cold_future_captures_both_banks_and_closure_mutates_the_same_cell_after_await() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, factory]) = pending_vm(["make_box", "with_cell"], &cancel);
    let values = run_root(&mut vm, &make_box, &[Argument::Scalar(11)], &cancel);
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        &mut vm,
        &factory,
        &[
            Argument::Scalar(3),
            Argument::Ref(&values),
            Argument::Scalar(4),
            Argument::Ref(&pending),
        ],
        &cancel,
    );
    drop((values, pending));
    // SAFETY: execution is idle. Only the cold Future owns the captured inputs.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let task = vm.start_task(&future).unwrap();
    assert!(matches!(vm.start_task(&future), Err(Fault::InvalidEntry)));
    drop(future);
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    // SAFETY: the chain is parked and registered with the heap; Scratch is idle.
    unsafe { vm.heap.collect(&[]) }.unwrap();

    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    // The closure first returns 5, then returns 12, and the outer read sees 12.
    // The two original scalar arguments and the captured array still contribute.
    assert_scalar_outcome(&task, 647);
}

#[test]
fn generated_futures_keep_both_capture_banks_and_share_cells_across_parking() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile("compact-kernel-async.kgr", ASYNC, level, &cancel);
        let (image, [make_box, read_box, create]) = link(
            product,
            ["make_box", "read_box", "generated_future"],
            &cancel,
        );
        let mut vm = Vm::dedicated(image.image, Limits::default());
        let kept = run_root(&mut vm, &make_box, &[Argument::Scalar(11)], &cancel);
        let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let future = run_root(
            &mut vm,
            &create,
            &[
                Argument::Ref(&pending),
                Argument::Ref(&kept),
                Argument::Scalar(5),
                Argument::Scalar(4),
            ],
            &cancel,
        );
        assert_eq!(read_first(&mut vm, &read_box, &kept, &cancel), 11);
        drop((pending, kept));
        // SAFETY: Scratch is idle; the cold parent and child own their captures.
        unsafe { vm.heap.collect(&[]) }.unwrap();

        let task = vm.start_task(&future).unwrap();
        assert!(
            matches!(task.admission_origin().callable.generated.as_deref(),
            Some(GeneratedEntry::Closure { kind: ClosureKind::AsyncBlock, owner, .. })
            if owner.declaration.name() == Some("generated_future"))
        );
        drop(future);
        assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
        assert!(task.outcome().is_none());
        // SAFETY: both generated frames are parked with registered live roots.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert!(completion.complete(Value::Scalar(13)).unwrap());
        assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
        // Child result: 12 + 13 + 17 + 19 + 4. Parent observes the child's
        // mutation of the same cell (17), not its own pre-await value (10).
        assert_scalar_outcome(&task, 6684);
    }
}

#[test]
fn nested_await_releases_dead_caller_refs_and_caches_the_exact_callee_result() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, make_holder, read_box, factory]) =
        pending_vm(["make_box", "make_holder", "read_box", "outer"], &cancel);
    // Weak observations below are valid only through their designated collections.
    vm.heap.set_min_gc_threshold(usize::MAX);
    let [dead, kept, watched] =
        [3, 11, 91].map(|value| run_root(&mut vm, &make_box, &[Argument::Scalar(value)], &cancel));
    let [dead_slot, kept_slot, watch_slot] =
        [&dead, &kept, &watched].map(|root| vm.heap.root_slot(root.root()).unwrap());
    let holder = run_root(
        &mut vm,
        &make_holder,
        &[Argument::Ref(&dead), Argument::Ref(&kept)],
        &cancel,
    );
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        &mut vm,
        &factory,
        &[
            Argument::Ref(&holder),
            Argument::Ref(&watched),
            Argument::Ref(&pending),
        ],
        &cancel,
    );
    let task = vm.start_task(&future).unwrap();
    let alias = task.clone();
    drop((dead, kept, watched, holder, pending, future));
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    let watch = vm
        .watch_parked(&task, 1, "watched")
        .unwrap()
        .root()
        .expect("the outer frame must expose its debug-only parameter")
        .root()
        .clone();
    assert_eq!(vm.heap.root_slot(&watch).unwrap(), watch_slot);
    drop(watch);
    // `outer` removed both boxes from the holder. Only the live callee input
    // and the debug-only parameter should survive this collection.
    // SAFETY: no automatic sweep ran, all three keys were live when captured,
    // and the parked frames have registered roots. The dead key is not reused.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert!(
                !marked.is_marked(dead_slot),
                "out-of-scope caller box was retained"
            );
            assert!(marked.is_marked(kept_slot), "callee input was lost");
            assert!(
                marked.is_marked(watch_slot),
                "watch-only caller parameter was lost"
            );
        })
    }
    .unwrap();

    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    let original = Arc::downgrade(&task.outcome().expect("published task result"));
    drop(task);
    // SAFETY: the two keys were marked on the previous sweep and no automatic
    // sweep intervened. Only the surviving alias owns the completed result.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            assert!(marked.is_marked(kept_slot));
            assert!(
                !marked.is_marked(watch_slot),
                "terminal task still owns its parked watches"
            );
        })
    }
    .unwrap();
    let result = alias.outcome().unwrap();
    assert!(Arc::ptr_eq(&result, &original.upgrade().unwrap()));
    let Value::Ref(result) = result.as_ref().as_ref().unwrap() else {
        panic!("expected the original callee box")
    };
    assert_eq!(vm.heap.root_slot(result.root()).unwrap(), kept_slot);
    // B added the completion once, then A added the dead local's saved scalar once.
    assert_eq!(read_first(&mut vm, &read_box, result, &cancel), 21);
}

#[test]
fn async_resume_keeps_script_refs_across_await_and_bounded_loop() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let product = compile("compact-kernel-async-refs.kgr", REFS, level, &cancel);
        let (_, factory) = function(&product, "assemble");
        let (resume, _) = product
            .program()
            .functions
            .iter()
            .enumerate()
            .find(|(_, body)| {
                matches!(body.identity.generated.as_deref(),
                Some(GeneratedEntry::AsyncResume { factory: owner }) if owner.as_ref() == &factory)
            })
            .unwrap();
        let code = product.instructions(FunctionRef::new(resume)).unwrap();
        let fused = level == OptLevel::Release;
        for opcode in [
            Opcode::Await,
            Opcode::MakeArrayRef,
            Opcode::ArrayGetRef,
            Opcode::ArraySetRef,
            Opcode::MakeStruct,
            Opcode::GetStructFieldRef,
            Opcode::SetStructFieldRef,
            Opcode::MakeInterface,
            Opcode::CallInterface,
            Opcode::MakeResultErr,
            Opcode::TestEnumVariant,
            Opcode::GetEnumPayloadRef,
            Opcode::DisplayString,
            if fused {
                Opcode::ForLoopI32
            } else {
                Opcode::JumpBack
            },
            if fused {
                Opcode::StrConcatN
            } else {
                Opcode::StringPartsJoin
            },
        ] {
            assert!(
                code.iter().any(|op| op.opcode == opcode),
                "missing {opcode:?} at {level:?}"
            );
        }

        let (image, [assemble]) = link(product, ["assemble"], &cancel);
        let mut vm = Vm::dedicated(image.image, Limits::default());
        let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let future = run_root(
            &mut vm,
            &assemble,
            &[Argument::Ref(&pending), Argument::Scalar(1)],
            &cancel,
        );
        let task = vm.start_task(&future).unwrap();
        drop((pending, future));
        assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
        assert!(task.outcome().is_none());
        // SAFETY: the parked task registers its live roots; Scratch is idle.
        unsafe { vm.heap.collect(&[]) }.unwrap();

        assert!(completion.complete(Value::Scalar(3)).unwrap());
        // Dispatch and the first taken loop edge. No call precedes that edge.
        assert_eq!(vm.drive_bounded(2).unwrap(), DriveStatus::Runnable);
        assert_eq!(
            vm.watch_parked(&task, 0, "index").unwrap().scalar::<i32>(),
            Some(1)
        );
        // SAFETY: the yielded task registers its live roots; Scratch is idle.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);

        let outcome = task.outcome().unwrap();
        let Value::Ref(result) = outcome.as_ref().as_ref().unwrap() else {
            panic!("expected a rooted Result");
        };
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: the task outcome roots the Result and its payload in this heap.
        let (message, trace) = unsafe {
            assert_eq!(vm.heap.layout_tag(slot).unwrap(), 1);
            let [message] = vm.heap.refs(slot).unwrap() else {
                panic!("expected an Err with one reference payload");
            };
            (
                vm.heap.string(*message).unwrap(),
                vm.heap.error_trace(slot).unwrap(),
            )
        };
        assert_eq!(message, "seed/a/b/c");
        // `?` calls Core's synchronous Result helpers; their replacements
        // must retain the Err origin from this async resume body.
        let [frame] = trace.frames.as_ref() else {
            panic!("the original Err was constructed in the resumed task");
        };
        assert!(matches!(frame.function.generated.as_deref(),
            Some(GeneratedEntry::AsyncResume { factory: owner }) if owner.as_ref() == &factory));
        let source = frame.source.as_ref().unwrap();
        assert_eq!(
            &REFS[source.span.start as usize..source.span.end as usize],
            "Err(message)"
        );
    }
}

#[test]
fn bounded_sync_subchain_keeps_its_loop_index_and_can_finish_beside_a_spinner() {
    let cancel = CancellationToken::default();
    let product = compile_budget(&cancel);
    let (loop_id, _) = function(&product, "counted");
    let (tail_id, _) = function(&product, "tail_add");
    let (_, spinner_identity) = function(&product, "spinner");
    assert!(
        product
            .instructions(loop_id)
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::ForLoopI32)
    );
    assert_eq!(product.self_tail_calls(tail_id).unwrap().len(), 1);
    let (image, [bounded, spinner]) = link(product, ["bounded", "spinner"], &cancel);
    let limits = Limits {
        frames: 3,
        ..Limits::default()
    };
    let mut vm = Vm::dedicated(image.image.clone(), limits);
    let finite_future = run_root(
        &mut vm,
        &bounded,
        &[Argument::Scalar(2), Argument::Scalar(16)],
        &cancel,
    );
    let endless_future = run_root(&mut vm, &spinner, &[], &cancel);
    let finite = vm.start_task(&finite_future).unwrap();
    drop(finite_future);
    // Switch, A -> B, B -> C, and the first taken ForLoop edge.
    assert_eq!(vm.drive_bounded(4).unwrap(), DriveStatus::Runnable);
    assert!(finite.outcome().is_none());

    let endless = vm.start_task(&endless_future).unwrap();
    drop(endless_future);
    let mut turns = 0;
    while finite.outcome().is_none() && turns < 80 {
        assert_eq!(vm.drive_bounded(2).unwrap(), DriveStatus::Runnable);
        assert!(endless.outcome().is_none());
        turns += 1;
    }
    assert!(
        turns >= 12,
        "the remaining taken loop edges must consume budget"
    );
    // Sum 2 through 15, add 4 in each of three tail calls, then add 2 and 1000.
    assert_scalar_outcome(&finite, 1133);

    endless.cancel();
    assert_eq!(vm.drive_bounded(32).unwrap(), DriveStatus::Idle);
    let outcome = endless.outcome().unwrap();
    let Err(error) = outcome.as_ref() else {
        panic!("spinner should cancel")
    };
    assert!(matches!(error.fault, Fault::Cancelled));
    let parked = error
        .location
        .as_ref()
        .expect("spinner made a bounded turn");
    let body = image.image.code.body(parked.body).unwrap();
    let Some(GeneratedEntry::AsyncResume { factory }) = body.identity.generated.as_deref() else {
        panic!("spinner should park in its async resume body")
    };
    assert_eq!(factory.as_ref(), &spinner_identity);
    assert_eq!(body.instruction(parked.pc).opcode, Opcode::JumpBack);
}

#[test]
fn resume_on_empty_scratch_reserves_the_wider_callers_outgoing_window() {
    let cancel = CancellationToken::default();
    let product = compile_budget(&cancel);
    let (image, [wide]) = link(product, ["wide_caller"], &cancel);
    let mut vm = Vm::dedicated(image.image, Limits::default());
    let entry = vm.active.resolve_named(&wide).unwrap();
    let mut original = Scratch::default();
    let mut fresh = Scratch::default();
    let mut execution = Execution {
        native: None,
        observation: None,
        tasks: None,
        image: &vm.active,
        scratch: &mut original,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        before_instruction: None,
    };
    execution.enter(entry, &[Argument::Scalar(10)]).unwrap();
    let mut origin = FaultOrigin::Instruction;
    assert!(matches!(
        execution.drive_loop(&mut origin, &mut Some(1)),
        Ok(RunOutcome::Yielded { .. })
    ));
    let &[caller, callee] = execution.scratch.frames.as_slice() else {
        panic!("expected to park at the narrow callee's entry");
    };
    let caller_end = caller.bank_ends(execution.body(caller)).unwrap()[1];
    let top_end = callee.bank_ends(execution.body(callee)).unwrap()[1];
    assert!(caller_end > top_end);

    let saved = ParkedChain::capture(&mut execution, None).unwrap();
    execution.scratch.clear();
    execution.scratch = &mut fresh;
    saved.restore(&mut execution).unwrap();
    assert!(execution.scratch.scalars.capacity() >= caller_end);
    assert!(matches!(
        execution.drive_loop(&mut origin, &mut None),
        Ok(RunOutcome::Complete(Value::Scalar(46)))
    ));
}

#[test]
fn static_initializer_finishes_without_yielding_when_it_exhausts_the_budget() {
    let cancel = CancellationToken::default();
    let product = compile_budget(&cancel);
    let (image, [factory]) = link(product, ["read_total"], &cancel);
    let mut vm = Vm::dedicated(image.image, Limits::default());
    let [first, second] = [(), ()].map(|()| {
        let future = run_root(&mut vm, &factory, &[], &cancel);
        vm.start_task(&future).unwrap()
    });
    // Dispatch plus the call from the cold static initializer to counted.
    assert_eq!(vm.drive_bounded(2).unwrap(), DriveStatus::Runnable);
    assert_scalar_outcome(&first, 119);
    assert!(second.outcome().is_none());
    assert_eq!(vm.drive_bounded(2).unwrap(), DriveStatus::Idle);
    assert_scalar_outcome(&second, 119);
}

#[test]
fn cancellation_after_wake_prevents_post_await_side_effects() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, read_box, factory]) =
        pending_vm(["make_box", "read_box", "write_after_wait"], &cancel);
    let values = run_root(&mut vm, &make_box, &[Argument::Scalar(17)], &cancel);
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        &mut vm,
        &factory,
        &[Argument::Ref(&pending), Argument::Ref(&values)],
        &cancel,
    );
    let task = vm.start_task(&future).unwrap();
    drop((future, pending));
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());

    assert!(completion.complete(Value::Scalar(25)).unwrap());
    assert_eq!(vm.drive_bounded(0).unwrap(), DriveStatus::Runnable);
    task.cancel();
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    let Err(error) = outcome.as_ref() else {
        panic!("ready task resumed after cancellation")
    };
    assert!(matches!(error.fault, Fault::Cancelled));
    let span = error
        .location
        .as_ref()
        .unwrap()
        .source
        .as_ref()
        .unwrap()
        .span
        .clone();
    assert_eq!(
        &ASYNC[span.start as usize..span.end as usize],
        "pending.await"
    );
    assert_eq!(read_first(&mut vm, &read_box, &values, &cancel), 17);
}

struct HostWake(mpsc::Sender<()>);

impl Wake for HostWake {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(());
    }
}

#[test]
fn owned_string_completion_wakes_the_host_and_survives_waiter_cancellation() {
    let cancel = CancellationToken::default();
    let product = compile(
        "compact-kernel-async.kgr",
        ASYNC,
        OptLevel::Release,
        &cancel,
    );
    let bytes = CompactArtifact::from_verified(product, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (product, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let (image, [make_box, read_box, factory]) = link(
        product,
        ["make_box", "read_box", "string_after_wait"],
        &cancel,
    );
    let mut vm = Vm::dedicated(image.image, Limits::default());
    let string = Ty::builtin(BuiltinType::String);
    let (first, completion) = vm.pending_future(string.clone()).unwrap();
    let peer = vm.pending_string_waiter(&completion).unwrap();
    let late = vm.pending_string_waiter(&completion).unwrap();
    let [
        (first, first_effects),
        (peer, peer_effects),
        (late, late_effects),
    ] = [first, peer, late].map(|pending| {
        let effects = run_root(&mut vm, &make_box, &[Argument::Scalar(0)], &cancel);
        let future = run_root(
            &mut vm,
            &factory,
            &[Argument::Ref(&pending), Argument::Ref(&effects)],
            &cancel,
        );
        (future, effects)
    });

    let abandoned = vm.start_task(&first).unwrap();
    drop(first);
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    abandoned.cancel();
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    assert!(matches!(abandoned.outcome().unwrap().as_ref(),
        Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert_eq!(read_first(&mut vm, &read_box, &first_effects, &cancel), 0);

    // The producer must survive even when no peer was registered yet.
    let task = vm.start_task(&peer).unwrap();
    drop(peer);
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    // SAFETY: only registered roots are live while the driver is waiting.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let (wake, woke) = mpsc::channel();
    let waker = Waker::from(Arc::new(HostWake(wake)));
    vm.set_task_waker(waker.clone());
    assert!(matches!(woke.try_recv(), Err(mpsc::TryRecvError::Empty)));

    // Split a multi-byte character at the conversion chunk boundary.
    let text = "a".repeat(4095) + "🦀é";
    let sent = text.clone();
    let producer = thread::spawn(move || {
        assert!(matches!(
            completion.complete(Value::Scalar(9)),
            Err(Fault::InvalidEntry)
        ));
        assert!(completion.complete_string(sent).unwrap());
        assert!(!completion.complete_string("replacement".into()).unwrap());
    });
    woke.recv_timeout(Duration::from_secs(5)).unwrap();
    producer.join().unwrap();
    assert!(matches!(woke.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert!(task.outcome().is_none());
    // Registering after the notification also sees the already queued work.
    vm.set_task_waker(waker);
    woke.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);

    let late_task = vm.start_task(&late).unwrap();
    drop(late);
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    for cached in [task, late_task].map(|task| task.outcome().unwrap()) {
        // SAFETY: after the handles are dropped, their cached outcomes alone
        // retain the two returned strings. No Scratch is active.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        let Value::Ref(result) = cached.as_ref().as_ref().unwrap() else {
            panic!("expected a rooted completion string");
        };
        assert_eq!(result.ty(), &string);
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: resolving the live root proves the string is readable.
        assert_eq!(unsafe { vm.heap.string(slot) }, Ok(text.as_str()));
    }
    assert_eq!(read_first(&mut vm, &read_box, &peer_effects, &cancel), 1);
    assert_eq!(read_first(&mut vm, &read_box, &late_effects, &cancel), 1);
}

#[test]
fn joined_branches_wait_independently_and_keep_results_in_input_order() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, read_box, factory]) =
        pending_vm(["make_box", "read_box", "string_after_wait"], &cancel);
    let [
        (left, complete_left, left_effects),
        (right, complete_right, right_effects),
    ] = [(), ()].map(|()| {
        let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::String)).unwrap();
        let effects = run_root(&mut vm, &make_box, &[Argument::Scalar(0)], &cancel);
        let future = run_root(
            &mut vm,
            &factory,
            &[Argument::Ref(&pending), Argument::Ref(&effects)],
            &cancel,
        );
        (future, completion, effects)
    });

    let joined = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    for future in [&left, &right] {
        assert!(matches!(vm.start_task(future), Err(Fault::InvalidEntry)));
    }
    drop((left, right));
    assert_eq!(vm.drive_bounded(1).unwrap(), DriveStatus::Runnable);
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(complete_right.complete_string("right".into()).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(joined.outcome().is_none());
    assert_eq!(read_first(&mut vm, &read_box, &right_effects, &cancel), 1);
    assert_eq!(read_first(&mut vm, &read_box, &left_effects, &cancel), 0);
    // SAFETY: both the waiting continuation and the group's unreported right
    // result are registered roots; no Scratch is active.
    unsafe { vm.heap.collect(&[]) }.unwrap();

    assert!(complete_left.complete_string("left".into()).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    let cached = joined.outcome().unwrap();
    drop(joined);
    // SAFETY: only the cached pair owns the published results now.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    let JoinValue::Pair(results) = cached.as_ref().as_ref().unwrap() else {
        panic!("plain join returns both branch values");
    };
    for (result, expected) in results.iter().zip(["left", "right"]) {
        let Value::Ref(result) = result else {
            panic!("expected an owned String")
        };
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: resolving the group output root keeps the object readable.
        assert_eq!(unsafe { vm.heap.string(slot) }, Ok(expected));
    }
    assert_eq!(read_first(&mut vm, &read_box, &left_effects, &cancel), 1);
}

#[rstest]
#[case::failure(false)]
#[case::parent_cancellation(true)]
fn join_closes_parked_siblings_before_terminal_publication(#[case] cancel_parent: bool) {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, read_box, left, right]) = pending_vm(
        [
            "make_box",
            "read_box",
            "write_after_wait",
            "index_after_wait",
        ],
        &cancel,
    );
    let effects = run_root(&mut vm, &make_box, &[Argument::Scalar(17)], &cancel);
    let [(left, complete_left), (right, complete_right)] = [&left, &right].map(|factory| {
        let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let future = run_root(
            &mut vm,
            factory,
            &[Argument::Ref(&pending), Argument::Ref(&effects)],
            &cancel,
        );
        (future, completion)
    });
    let joined = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    drop((left, right));
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(joined.outcome().is_none());

    if cancel_parent {
        thread::scope(|threads| threads.spawn(|| joined.cancel()).join().unwrap());
    } else {
        assert!(complete_right.complete(Value::Scalar(5)).unwrap());
    }
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    let cached = joined.outcome().unwrap();
    let Err(error) = cached.as_ref() else {
        panic!("pair should not finish successfully")
    };
    if cancel_parent {
        assert!(matches!(error.fault, Fault::Cancelled));
    } else {
        assert!(matches!(error.fault, Fault::ArrayIndexOutOfBounds));
        let span = &error
            .location
            .as_ref()
            .unwrap()
            .source
            .as_ref()
            .unwrap()
            .span;
        assert_eq!(
            &ASYNC[span.start as usize..span.end as usize],
            "values[index]"
        );
    }
    assert!(!complete_left.complete(Value::Scalar(3)).unwrap());
    assert!(!complete_right.complete(Value::Scalar(0)).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    assert_eq!(read_first(&mut vm, &read_box, &effects, &cancel), 17);
}

#[test]
fn closing_a_waiting_scope_retires_its_endpoint_without_cancelling_a_sibling() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, read_box, factory]) =
        pending_vm(["make_box", "read_box", "write_after_wait"], &cancel);
    let left_scope = vm.open_task_scope();
    let right_scope = vm.open_task_scope();
    let [(left, late, left_box), (right, ready, right_box)] =
        [&left_scope, &right_scope].map(|scope| {
            let values = run_root(&mut vm, &make_box, &[Argument::Scalar(17)], &cancel);
            let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
            let future = run_root(
                &mut vm,
                &factory,
                &[Argument::Ref(&pending), Argument::Ref(&values)],
                &cancel,
            );
            (
                vm.start_scoped_task(scope, &future).unwrap(),
                completion,
                values,
            )
        });
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(right.outcome().is_none());
    drop(right);
    vm.close_task_scope(&left_scope).unwrap();
    let outcome = left.outcome().unwrap();
    assert!(matches!(outcome.as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(!late.complete(Value::Scalar(23)).unwrap());
    assert!(ready.complete(Value::Scalar(42)).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    assert_eq!(read_first(&mut vm, &read_box, &left_box, &cancel), 17);
    assert_eq!(read_first(&mut vm, &read_box, &right_box, &cancel), 17 + 42);
}

#[test]
fn insufficient_resume_capacity_cannot_publish_the_await_result_or_replay_effects() {
    let cancel = CancellationToken::default();
    let (mut vm, [make_box, read_box, factory]) =
        pending_vm(["make_box", "read_box", "write_after_wait"], &cancel);
    let values = run_root(&mut vm, &make_box, &[Argument::Scalar(17)], &cancel);
    let (pending, complete) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_root(
        &mut vm,
        &factory,
        &[Argument::Ref(&pending), Argument::Ref(&values)],
        &cancel,
    );
    let task = vm.start_task(&future).unwrap();
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    let limits = vm.limits;
    vm.limits.bytes = 1;
    assert!(complete.complete(Value::Scalar(99)).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    let Err(error) = outcome.as_ref() else {
        panic!("resume must exceed the stack budget")
    };
    assert!(matches!(error.fault, Fault::StackOverflow));
    assert!(error.location.is_some());
    vm.limits = limits;
    assert_eq!(read_first(&mut vm, &read_box, &values, &cancel), 17);
}

#[test]
fn parked_and_cold_futures_keep_v1_code_but_call_v3_before_releasing_the_lease() {
    let cancel = CancellationToken::default();
    let product = compile(RELOAD_URI, RELOAD, OptLevel::None, &cancel);
    let fingerprint = product
        .program()
        .source_manifest
        .as_ref()
        .unwrap()
        .documents
        .iter()
        .find(|document| document.uri.ends_with(RELOAD_URI))
        .unwrap()
        .fingerprint;
    let (initial, [delayed, helper]) = link(product, ["delayed", "helper"], &cancel);
    let old_lease = Arc::downgrade(&initial.image.code);
    let old_view = Arc::downgrade(&initial.image);
    let old_id = initial.image.image_id();
    let first_epoch = initial.image.epoch();
    let shared = Arc::new(SharedProgram::new(initial));
    let mut vm = Vm::actor(shared.clone(), Limits::default());
    vm.heap.set_min_gc_threshold(usize::MAX);

    let output = Ty::builtin(BuiltinType::I32);
    let (pending_parked, resume_parked) = vm.pending_future(output.clone()).unwrap();
    let (pending_cold, resume_cold) = vm.pending_future(output).unwrap();
    let [parked, cold, abandoned] = [
        (&pending_parked, 0),
        (&pending_cold, 1),
        (&pending_parked, 0),
    ]
    .map(|(pending, checked)| {
        run_root(
            &mut vm,
            &delayed,
            &[Argument::Ref(pending), Argument::Scalar(checked)],
            &cancel,
        )
    });
    let parked_task = vm.start_task(&parked).unwrap();
    drop((parked, pending_parked, pending_cold));
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Waiting);
    assert!(parked_task.outcome().is_none());

    for (offset, (helper_delta, resume_delta)) in [(20, 200), (30, 300)].into_iter().enumerate() {
        let replacement = RELOAD
            .replace("value + 10", &format!("value + {helper_delta}"))
            .replace(
                "helper(value) + 100",
                &format!("helper(value) + {resume_delta}"),
            );
        let next = shared
            .prepare(&cancel, |_| {
                Ok(compile_draft(
                    RELOAD_URI,
                    &replacement,
                    OptLevel::None,
                    &cancel,
                ))
            })
            .unwrap();
        shared.publish(next).unwrap();
        assert_eq!(shared.snapshot().epoch(), first_epoch + offset as u64 + 1);
    }
    // Adoption skips v2, without resuming the waiting task or claiming the cold one.
    assert!(matches!(
        vm.run_named(&helper, &[Argument::Scalar(5)], &cancel)
            .unwrap(),
        Value::Scalar(35)
    ));
    assert!(old_view.upgrade().is_none());
    assert!(old_lease.upgrade().is_some());

    let abandoned_slot = vm.heap.root_slot(abandoned.root()).unwrap();
    drop(abandoned);
    // SAFETY: the slot was live when observed and there is no intervening sweep.
    // All parked edges are registered, and the abandoned key is not reused.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(!marked.is_marked(abandoned_slot)))
    }
    .unwrap();
    assert!(old_lease.upgrade().is_some());

    assert!(resume_parked.complete(Value::Scalar(5)).unwrap());
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    assert_scalar_outcome(&parked_task, 135); // v3 helper (+30), v1 resume (+100).
    assert!(
        old_lease.upgrade().is_some(),
        "the never-admitted cold Future still owns v1"
    );

    assert!(resume_cold.complete(Value::Scalar(5)).unwrap());
    let cold_task = vm.start_task(&cold).unwrap();
    drop(cold);
    assert_eq!(vm.drive_bounded(64).unwrap(), DriveStatus::Idle);
    assert!(
        old_lease.upgrade().is_none(),
        "completed frames and swept cold Futures must not pin v1"
    );
    let creation = cold_task.admission_origin();
    assert_eq!((creation.image_id, creation.epoch), (old_id, first_epoch));
    let Some(GeneratedEntry::AsyncResume { factory }) = creation.callable.generated.as_deref()
    else {
        panic!("admission diagnostics identify the selected resume body");
    };
    assert_eq!(factory.declaration.name(), Some("delayed"));
    let outcome = cold_task.outcome().expect("detached terminal outcome");
    let Err(error) = outcome.as_ref() else {
        panic!("only v3's helper result overflows in the v1 checked body")
    };
    assert!(matches!(error.fault, Fault::Overflow));
    let location = error.location.as_ref().unwrap();
    assert_eq!(location.image_id, old_id);
    let source = location.source.as_ref().unwrap();
    assert!(source.uri.ends_with(RELOAD_URI));
    assert_eq!(source.fingerprint, fingerprint);
    assert_eq!(
        &RELOAD[source.span.start as usize..source.span.end as usize],
        "selected + 2147483513"
    );
}

pub(in crate::vm) fn compile_budget(cancel: &CancellationToken) -> VerifiedCompactProgram {
    compile(
        "compact-kernel-async-budget.kgr",
        BUDGET,
        OptLevel::Release,
        cancel,
    )
}

fn pending_vm<const N: usize>(
    names: [&str; N],
    cancel: &CancellationToken,
) -> (Vm, [NamedEntry; N]) {
    let product = compile("compact-kernel-async.kgr", ASYNC, OptLevel::None, cancel);
    let (image, entries) = link(product, names, cancel);
    (Vm::dedicated(image.image, Limits::default()), entries)
}

fn compile(
    uri: &str,
    source: &str,
    level: OptLevel,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(compile_draft(uri, source, level, cancel), cancel).unwrap()
}

fn compile_draft(
    uri: &str,
    source: &str,
    level: OptLevel,
    cancel: &CancellationToken,
) -> CompactProgram {
    let file = Arc::new(SourceFile::new(uri, source));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some(
                                "future"
                                    | "task"
                                    | "cmp"
                                    | "option"
                                    | "default"
                                    | "ops"
                                    | "iter"
                                    | "fmt"
                                    | "result"
                                    | "convert"
                            )
                        )
                    || module.package().as_str() == "kagari-alloc" && module.path_eq(&["string"]))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    let mir = lower_program_with_demands(&input, &options, None).unwrap();

    let product = compact_emit::emit_with_level(&mir, level, cancel).unwrap();
    let bytes = wire::encode(&product, cancel).unwrap();
    wire::decode(&bytes, cancel).unwrap()
}

fn link<const N: usize>(
    product: VerifiedCompactProgram,
    names: [&str; N],
    cancel: &CancellationToken,
) -> (StagedProgram, [NamedEntry; N]) {
    let ids = names.map(|name| function(&product, name).1);
    let image = link_core_fixture(product, cancel);
    let entries = ids.map(|id| image.bind_named(&id).unwrap());
    (image, entries)
}

fn run_root(
    vm: &mut Vm,
    entry: &NamedEntry,
    args: &[Argument<'_>],
    cancel: &CancellationToken,
) -> TypedRoot {
    let Value::Ref(root) = vm.run_named(entry, args, cancel).unwrap() else {
        panic!("expected a rooted reference result")
    };
    root
}

fn read_first(
    vm: &mut Vm,
    read_box: &NamedEntry,
    values: &TypedRoot,
    cancel: &CancellationToken,
) -> u64 {
    let Value::Scalar(value) = vm
        .run_named(read_box, &[Argument::Ref(values)], cancel)
        .unwrap()
    else {
        panic!("expected the box's scalar value")
    };
    value
}

fn assert_scalar_outcome(task: &TaskHandle, expected: u64) {
    let outcome = task.outcome().expect("task did not terminate");
    let Value::Scalar(value) = outcome.as_ref().as_ref().unwrap() else {
        panic!("expected a scalar task result")
    };
    assert_eq!(*value, expected);
}
