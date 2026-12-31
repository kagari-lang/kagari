use std::sync::Arc;
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use std::thread;

use kagari_base::cancellation::CancellationToken;
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use kagari_bytecode::word::Opcode;
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::vm::{Argument, Fault, RuntimeLimits, Value, Vm, driver::DriveStatus};
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
use crate::{
    debugger::{
        Breakpoint, DebugCommand, DebugError, DebugEvent, InspectQuery, InspectReply, Page,
        StopReason, ThreadKind, ThreadState,
    },
    vm::{
        debug::DebugPoint,
        driver::join::{ColdJoin, JoinValue},
        tests::resume_of,
    },
};

use super::{assert_scalar_outcome, compile, link, read_first, run_root};

const URI: &str = "compact-kernel-async-tasks.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-async-tasks.kgr");

#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
#[test]
fn debugger_stops_private_script_and_join_resumes_without_exposing_debug_points() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let [producer, branch] = ["produce", "observe"].map(|name| {
        let body = resume_of(&product, name);
        let op = product
            .instructions(body)
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::Await)
            .unwrap();
        (body.index() as u32, op.start_pc, op.next_pc)
    });
    let (image, [input, read, produce, observe]) = link(
        product,
        ["input", "read_first", "produce", "observe"],
        &cancel,
    );
    let [[park, producer], [other, branch]] =
        [producer, branch].map(|(body_index, start, next)| {
            [start, next].map(|pc| Breakpoint {
                image_id: image.revision.image_id(),
                body_index,
                pc,
            })
        });
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let value = run_root(&mut vm, &input, &[Argument::Scalar(3)], &cancel);
    let cold = run_root(
        &mut vm,
        &produce,
        &[Argument::Ref(&gate), Argument::Ref(&value)],
        &cancel,
    );
    let scope = vm.open_task_scope();
    let task = vm.start_script_task(&scope, &cold).unwrap();
    let [(left, a), (right, b)] = [(); 2].map(|()| {
        let flag = run_root(&mut vm, &input, &[Argument::Scalar(0)], &cancel);
        let future = run_root(
            &mut vm,
            &observe,
            &[Argument::Ref(&task), Argument::Ref(&flag)],
            &cancel,
        );
        (future, flag)
    });
    let joined = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpoints(vec![park, other, branch]))
        .unwrap();
    let worker = thread::spawn(move || {
        let mut reject =
            |_: &mut DebugPoint<'_, '_>| panic!("private work leaked to drive_observed");
        assert_eq!(
            vm.drive_observed(&mut reject, None).unwrap(),
            DriveStatus::Waiting
        );
        assert!(done.complete(Value::Scalar(41)).unwrap());
        assert_eq!(
            vm.drive_observed(&mut reject, None).unwrap(),
            DriveStatus::Idle
        );
        for flag in [&a, &b] {
            assert_eq!(read_first(&mut vm, &read, flag, &cancel), 41);
        }
        vm.close_task_scope(&scope).unwrap();
    });
    let mut parked = None;
    let mut branches = Vec::new();
    for (index, expected) in [park, other, other, producer, branch, branch]
        .into_iter()
        .enumerate()
    {
        let DebugEvent::Stopped {
            id,
            thread,
            reason,
            site,
            frame_count,
            ..
        } = endpoint.recv().unwrap()
        else {
            panic!("unexpected log output")
        };
        let expected_reason = if expected == producer {
            StopReason::Step
        } else {
            StopReason::Breakpoint
        };
        assert_eq!((reason, site, frame_count), (expected_reason, expected, 1));
        assert!(joined.outcome().is_none());
        let InspectReply::Threads { total, threads } = endpoint
            .inspect(id, InspectQuery::Threads(Page { start: 0, count: 8 }))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(total, [3, 3, 3, 3, 2, 1][index]);
        assert_eq!(threads.len(), total);
        assert_eq!(
            (threads[0].id, threads[0].state),
            (thread, ThreadState::Active)
        );
        assert!(matches!(thread.kind(), ThreadKind::Task(_)));
        if site == park {
            assert!(threads[1..].iter().all(|t| t.state == ThreadState::Cold));
        } else if site == other {
            assert!(!branches.contains(&thread));
            branches.push(thread);
        } else if site == branch {
            let position = branches.iter().position(|&other| other == thread).unwrap();
            branches.remove(position);
        }
        let InspectReply::Stack { frames, .. } = endpoint
            .inspect(id, InspectQuery::Stack(Page { start: 0, count: 1 }))
            .unwrap()
        else {
            panic!()
        };
        let activation = frames[0].activation;
        if site == park {
            parked = Some((thread, activation));
            endpoint.send(DebugCommand::StepOver(id)).unwrap();
        } else {
            assert_eq!(Some((thread, activation)) == parked, site == producer);
            endpoint.send(DebugCommand::Continue(id)).unwrap();
        }
    }
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    worker.join().unwrap();
    let outcome = joined.outcome().unwrap();
    assert!(matches!(
        outcome.as_ref(),
        Ok(JoinValue::Pair([Value::Ref(_), Value::Ref(_)]))
    ));
}

#[test]
fn script_task_shares_one_traced_result_and_cancelled_waiter_detaches() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::Release, &cancel);
    let (image, [input, read, produce, observe]) = link(
        product,
        ["input", "read_first", "produce", "observe"],
        &cancel,
    );
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    vm.heap.set_young_budget(usize::MAX);
    let (gate, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let value = run_root(&mut vm, &input, &[Argument::Scalar(3)], &cancel);
    let result_key = vm.heap.root_slot(value.root()).unwrap();
    let cold = run_root(
        &mut vm,
        &produce,
        &[Argument::Ref(&gate), Argument::Ref(&value)],
        &cancel,
    );
    let scope = vm.open_task_scope();
    let mut other = Vm::dedicated(image.revision, RuntimeLimits::default());
    let foreign = other.open_task_scope();
    assert!(matches!(
        vm.start_script_task(&foreign, &cold),
        Err(Fault::InvalidEntry)
    ));
    assert!(matches!(
        other.start_script_task(&foreign, &cold),
        Err(Fault::Heap(_))
    ));
    let task = vm.start_script_task(&scope, &cold).unwrap();
    assert!(matches!(
        vm.start_script_task(&scope, &cold),
        Err(Fault::FutureClaimed)
    ));
    drop((cold, value, gate));

    let flag = run_root(&mut vm, &input, &[Argument::Scalar(0)], &cancel);
    let enqueue = |vm: &mut Vm| {
        let cold = run_root(
            vm,
            &observe,
            &[Argument::Ref(&task), Argument::Ref(&flag)],
            &cancel,
        );
        vm.start_task(&cold).unwrap()
    };
    let abandoned = enqueue(&mut vm);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    abandoned.cancel();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(
        matches!(abandoned.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
    );
    assert_eq!(read_first(&mut vm, &read, &flag, &cancel), 0);

    // There were no other Task waiters when cancellation detached the first.
    // Now two genuine script awaits park concurrently on that same producer.
    let peers = [enqueue(&mut vm), enqueue(&mut vm)];
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert!(peers.iter().all(|waiter| waiter.outcome().is_none()));
    assert!(completion.complete(Value::Scalar(41)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    for waiter in peers {
        let outcome = waiter.outcome().unwrap();
        let Ok(Value::Ref(root)) = outcome.as_ref() else {
            panic!("expected managed output")
        };
        assert_eq!(vm.heap.root_slot(root.root()).unwrap(), result_key);
        assert_eq!(read_first(&mut vm, &read, root, &cancel), 41);
    }
    assert_eq!(read_first(&mut vm, &read, &flag, &cancel), 41);

    // Only the live script Task now keeps the original result reachable.
    // SAFETY: Scratch is idle and the remaining script handle has a root.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(marked.is_marked(result_key)))
    }
    .unwrap();
    let late = enqueue(&mut vm);
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let outcome = late.outcome().unwrap();
    let Ok(Value::Ref(root)) = outcome.as_ref() else {
        panic!("expected cached output")
    };
    assert_eq!(vm.heap.root_slot(root.root()).unwrap(), result_key);
    drop((task, late, outcome));
    // SAFETY: the key was marked at the previous collection and has not been swept.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(!marked.is_marked(result_key)))
    }
    .unwrap();
}

#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
#[test]
fn debugger_traps_on_the_resumed_producer_before_notifying_its_waiter() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let body = resume_of(&product, "trap_after").index() as u32;
    let (image, [producer, observe]) = link(product, ["trap_after", "observe_scalar"], &cancel);
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let scope = vm.open_task_scope();
    let (gate, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let cold = run_root(&mut vm, &producer, &[Argument::Ref(&gate)], &cancel);
    let task = vm.start_script_task(&scope, &cold).unwrap();
    let cold = run_root(&mut vm, &observe, &[Argument::Ref(&task)], &cancel);
    let waiter = vm.start_task(&cold).unwrap();
    let endpoint = vm.listen_debugger(Default::default());
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
    let worker = thread::spawn(move || {
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        assert!(completion.complete(Value::Scalar(1)).unwrap());
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        vm.close_task_scope(&scope).unwrap();
    });
    let DebugEvent::Stopped {
        id, site, reason, ..
    } = endpoint.recv().unwrap()
    else {
        panic!()
    };
    assert_eq!((reason, site.body_index), (StopReason::Trap, body));
    assert!(waiter.outcome().is_none());
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    assert_eq!(endpoint.recv(), Err(DebugError::Closed));
    worker.join().unwrap();
    let outcome = waiter.outcome().unwrap();
    let Err(error) = outcome.as_ref() else {
        panic!()
    };
    assert!(
        matches!(&error.fault, Fault::TaskDependency(cause) if matches!(cause.original.fault, Fault::Overflow))
    );
    assert_eq!(error.location.as_ref().unwrap().pc, site.pc);
}

#[test]
fn script_task_waiters_observe_cached_failure_from_the_producer() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let (image, [producer, observe]) = link(product, ["trap_after", "observe_scalar"], &cancel);
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    for cancelled in [false, true] {
        let scope = vm.open_task_scope();
        let (gate, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let cold = run_root(&mut vm, &producer, &[Argument::Ref(&gate)], &cancel);
        let task = vm.start_script_task(&scope, &cold).unwrap();
        let enqueue = |vm: &mut Vm| {
            let cold = run_root(vm, &observe, &[Argument::Ref(&task)], &cancel);
            vm.start_task(&cold).unwrap()
        };
        let first = enqueue(&mut vm);
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        if cancelled {
            vm.close_task_scope(&scope).unwrap();
            assert!(!completion.complete(Value::Scalar(1)).unwrap());
        } else {
            assert!(completion.complete(Value::Scalar(1)).unwrap());
        }
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        let late = enqueue(&mut vm);
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        let first = first.outcome().unwrap();
        let late = late.outcome().unwrap();
        let (Err(first), Err(late)) = (first.as_ref(), late.as_ref()) else {
            panic!("waiter continued on failure")
        };
        let (Fault::TaskDependency(cause), Fault::TaskDependency(cached)) =
            (&first.fault, &late.fault)
        else {
            panic!("expected dependency failure")
        };
        assert!(Arc::ptr_eq(&cause.original, &cached.original));
        assert!(matches!(
            (&cause.original.fault, cancelled),
            (Fault::Overflow, false) | (Fault::Cancelled, true)
        ));
        let origin = cause.original.location.as_ref().unwrap();
        assert!(origin.origin.is_some());
        for error in [first, late] {
            let location = error.location.as_ref().unwrap();
            assert_eq!((location.body, location.pc), (origin.body, origin.pc));
        }
    }
}

#[test]
fn script_task_wait_rejects_dependency_cycles_and_transfers_unit_and_scalars() {
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, OptLevel::None, &cancel);
    let (image, [new_link, attach, follow, observe_scalar, unit, observe_unit]) = link(
        product,
        [
            "link",
            "attach",
            "follow",
            "observe_scalar",
            "unit",
            "observe_unit",
        ],
        &cancel,
    );
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let scope = vm.open_task_scope();
    let links = [(); 3].map(|()| run_root(&mut vm, &new_link, &[], &cancel));
    let tasks = links.each_ref().map(|link| {
        let cold = run_root(&mut vm, &follow, &[Argument::Ref(link)], &cancel);
        vm.start_script_task(&scope, &cold).unwrap()
    });
    // The first two tasks wait on each other. The independent third has no
    // dependency and must still deliver its scalar result.
    for (link, dependency) in links.iter().zip([&tasks[1], &tasks[0]]) {
        assert!(matches!(
            vm.run_named(
                &attach,
                &[Argument::Ref(link), Argument::Ref(dependency)],
                &cancel
            ),
            Ok(Value::Unit)
        ));
    }
    let observe = |vm: &mut Vm, task| {
        let cold = run_root(vm, &observe_scalar, &[Argument::Ref(task)], &cancel);
        vm.start_task(&cold).unwrap()
    };
    let cycle = observe(&mut vm, &tasks[0]);
    let scalar = observe(&mut vm, &tasks[2]);
    let cold = run_root(&mut vm, &unit, &[], &cancel);
    let task = vm.start_script_task(&scope, &cold).unwrap();
    let cold = run_root(&mut vm, &observe_unit, &[Argument::Ref(&task)], &cancel);
    let unit = vm.start_task(&cold).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(
        matches!(cycle.outcome().unwrap().as_ref(), Err(error) if matches!(&error.fault, Fault::TaskDependency(cause) if matches!(cause.original.fault, Fault::TaskWaitCycle)))
    );
    assert_scalar_outcome(&scalar, 21);
    assert_scalar_outcome(&unit, 7);
}
