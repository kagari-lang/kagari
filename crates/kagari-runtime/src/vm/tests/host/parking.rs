use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{verify::VerifiedCompactProgram, wire, word::Opcode};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    host::HostFault,
    task::script::TaskResult,
    vm::{
        Argument, Fault, RuntimeLimits, TypedRoot, Value, Vm,
        aggregate::ReflectionAccessError,
        driver::{
            DriveStatus,
            join::{ColdJoin, JoinValue},
        },
    },
};

use super::{link_fixture, retention_fixture, run_ref};

#[test]
fn script_tasks_and_join_branches_return_revoked_proxies_without_export() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["return_player"], &cancel);
    let handle = vm.insert_host(&schema, 11_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let [cold, left, right] =
        [(); 3].map(|()| run_ref(&mut vm, &factory, &[Argument::Ref(&player)], &cancel));
    let scope = vm.open_task_scope();
    let script = vm.start_script_task(&scope, &cold).unwrap();
    let joined = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    vm.remove_host(handle).unwrap();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);

    let slot = vm.heap.root_slot(script.root()).unwrap();
    assert!(matches!(
        vm.heap.script_task(slot).unwrap().outcome(),
        Some(Ok(TaskResult::Ref))
    ));
    assert!(vm.take_task_event().is_none());
    let outcome = joined.outcome().unwrap();
    let Ok(JoinValue::Pair(pair)) = outcome.as_ref() else {
        panic!("both internal branches must return the proxy");
    };
    for value in pair {
        assert!(matches!(value, Value::Ref(root)
            if vm.heap.root_slot(root.root()).unwrap() == vm.heap.root_slot(player.root()).unwrap()));
    }
}

#[test]
fn parked_roots_keep_component_aliases_and_watches() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["park_strings"], &cancel);
    let handle = vm.insert_host(&schema, 12_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let [live, watched] = ["after await", "watch only"].map(|text| TypedRoot {
        ty: Ty::builtin(BuiltinType::String),
        root: vm.root_string(text, &cancel).unwrap(),
    });
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let inputs = [&player, &live, &watched, &pending];
    let [proxy, text, watch, awaited] = inputs.map(|root| vm.heap.root_slot(root.root()).unwrap());
    let future = run_ref(&mut vm, &factory, &inputs.map(Argument::Ref), &cancel);
    let task = vm.start_task(&future).unwrap();
    drop(future);

    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    let location = vm.parked_location(&task, 0).unwrap();
    let body = vm.view.revision.code.body(location.body).unwrap();
    let park = body.park(body.exec_pc(location.pc)).unwrap();
    for (name, bank) in [("pair", 0), ("watched", 1)] {
        let local = body
            .debug_locals()
            .iter()
            .find(|local| local.name == name)
            .unwrap();
        let index = usize::from(local.slot);
        assert_ne!(park.words(index / 64)[bank] & (1 << (index % 64)), 0);
        if name == "pair" {
            assert_eq!(
                body.values
                    .as_ref()
                    .unwrap()
                    .home(index)
                    .unwrap()
                    .layout
                    .width
                    .roots,
                2
            );
        }
    }

    drop((player, live, watched, pending));
    // SAFETY: all four weak keys were rooted until this collection. Only the
    // parked chain now owns the inputs; no dead key is used after the sweep.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            for slot in [proxy, text, watch, awaited] {
                assert!(marked.is_marked(slot));
            }
        })
    }
    .unwrap();
    let watched = vm.watch_parked(&task, 0, "watched").unwrap();
    assert_eq!(
        vm.heap.root_slot(watched.root().unwrap().root()).unwrap(),
        watch
    );
    let pair = vm.watch_parked(&task, 0, "pair").unwrap();
    let pair_slot = vm.heap.root_slot(pair.root().unwrap().root()).unwrap();
    // SAFETY: the materialized watch owns both alias positions.
    assert_eq!(unsafe { vm.heap.refs(pair_slot) }.unwrap(), &[text, text]);
    drop((pair, watched));
    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    let Ok(Value::Ref(result)) = outcome.as_ref() else {
        panic!("expected the original string");
    };
    assert_eq!(vm.heap.root_slot(result.root()).unwrap(), text);
}

#[test]
fn mutable_objects_and_awaited_operand_survive_parked_collection() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["park_mutable"], &cancel);
    let handle = vm.insert_host(&schema, 12_i32).unwrap();
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let awaited = vm.heap.root_slot(pending.root()).unwrap();
    let future = run_ref(&mut vm, &factory, &[Argument::Ref(&pending)], &cancel);
    let task = vm.start_task(&future).unwrap();
    drop((future, pending));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    let slots = ["counter", "values"].map(|name| {
        let watch = vm.watch_parked(&task, 0, name).unwrap();
        vm.heap.root_slot(watch.root().unwrap().root()).unwrap()
    });
    // SAFETY: the watches have dropped. Inspect the parked slots only during marking.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            for slot in slots.into_iter().chain([awaited]) {
                assert!(marked.is_marked(slot));
            }
        })
    }
    .unwrap();
    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        task.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(42))
    ));
    vm.remove_host(handle).unwrap();
}

#[test]
fn scoped_watch_edges_survive_gc_until_resume_or_cancellation() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["watch_only"], &cancel);
    for cancelled in [false, true] {
        let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let Value::Ref(future) = vm
            .run_scoped_host(
                &schema,
                &mut 17_i32,
                &factory,
                &[Argument::Scalar(37), Argument::Ref(&pending)],
                &cancel,
            )
            .unwrap()
        else {
            panic!("expected a cold Future");
        };
        let task = vm.start_task(&future).unwrap();
        drop((pending, future));
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
        let replacement = vm.insert_host(&schema, 99_i32).unwrap();
        // SAFETY: the saved Watch edges are the sole roots of the expired proxy.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        let player = vm.watch_parked(&task, 0, "player").unwrap();
        let wrapped = vm.watch_parked(&task, 0, "wrapped").unwrap();
        assert_eq!(player.ty(), Some(schema.ty()));
        assert_eq!(
            vm.watch_parked(&task, 0, "marker").unwrap().scalar::<i32>(),
            Some(37)
        );
        let proxy = vm.heap.root_slot(player.root().unwrap().root()).unwrap();
        let tuple = wrapped.root().unwrap();
        assert!(
            matches!(vm.reflect_get_index(tuple, 1, schema.ty(), &cancel),
            Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
        );
        drop(wrapped);
        if cancelled {
            task.cancel();
        } else {
            assert!(completion.complete(Value::Scalar(7)).unwrap());
        }
        assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
        let result = task.outcome().unwrap();
        if cancelled {
            assert!(
                matches!(result.as_ref(), Err(error) if matches!(error.fault, Fault::Cancelled))
            );
        } else {
            assert!(matches!(result.as_ref(), Ok(Value::Scalar(37))));
        }
        assert!(vm.parked_location(&task, 0).is_none());
        assert!(vm.watch_parked(&task, 0, "player").unwrap().ty().is_none());
        drop(player);
        // SAFETY: no collection intervenes after releasing the last Watch root.
        unsafe {
            vm.heap
                .collect_with_weak(&[], |marked| assert!(!marked.is_marked(proxy)))
        }
        .unwrap();
        vm.remove_host(replacement).unwrap();
    }
}

#[test]
fn cold_closure_cell_defers_expiry_to_the_resumed_field_read() {
    let cancel = CancellationToken::default();
    let fixture = retention_fixture(&cancel);
    for stripped in [false, true] {
        let mut program = wire::decode(&fixture.bytes, &cancel).unwrap();
        if stripped {
            for body in &mut program.functions {
                body.debug.locals.clear();
            }
        }
        let product = VerifiedCompactProgram::new(program, &cancel).unwrap();
        let (bindings, schema) = fixture.install(
            |_| panic!("stale getter ran"),
            |_, _| panic!("unexpected setter"),
        );
        let linked = link_fixture(product, bindings, &cancel);
        let factory = linked.bind_export("delay_swap").unwrap();
        let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
        let next = vm.insert_host(&schema, 26_i32).unwrap();
        let next = vm.host_root(next, schema.ty()).unwrap();
        for (scoped, read) in [(false, false), (false, true), (true, false), (true, true)] {
            let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
            let (future, handle) = if scoped {
                let Value::Ref(future) = vm
                    .run_scoped_host(
                        &schema,
                        &mut 17_i32,
                        &factory,
                        &[Argument::Ref(&next), Argument::Ref(&pending)],
                        &cancel,
                    )
                    .unwrap()
                else {
                    panic!("expected a scoped Future");
                };
                (future, None)
            } else {
                let handle = vm.insert_host(&schema, 41_i32).unwrap();
                let player = vm.host_root(handle, schema.ty()).unwrap();
                (
                    run_ref(
                        &mut vm,
                        &factory,
                        &[
                            Argument::Ref(&player),
                            Argument::Ref(&next),
                            Argument::Ref(&pending),
                        ],
                        &cancel,
                    ),
                    Some(handle),
                )
            };
            drop(pending);
            // SAFETY: only the cold Future owns the closure and its capture cell.
            unsafe { vm.heap.collect(&[]) }.unwrap();
            let task = vm.start_task(&future).unwrap();
            drop(future);
            assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
            // SAFETY: the parked chain and awaited operand have registered roots.
            unsafe { vm.heap.collect(&[]) }.unwrap();
            assert_eq!(
                vm.watch_parked(&task, 0, "range").unwrap().ty().is_none(),
                stripped
            );
            if let Some(handle) = handle {
                vm.remove_host(handle).unwrap();
            }
            let replacement = vm.insert_host(&schema, 99_i32).unwrap();
            assert!(completion.complete(Value::Scalar(u64::from(read))).unwrap());
            assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
            let result = task.outcome().unwrap();
            if read {
                let Err(error) = result.as_ref() else {
                    panic!("unexpected access to a replacement")
                };
                assert!(matches!(error.fault, Fault::Host(HostFault::StaleHandle)));
                let site = error.location.as_ref().unwrap();
                let body = vm.view.revision.code.body(site.body).unwrap();
                assert_eq!(
                    body.instruction(site.pc).opcode(),
                    Opcode::HostGetFieldScalar
                );
            } else {
                assert!(matches!(result.as_ref(), Ok(Value::Scalar(37))));
            }
            vm.remove_host(replacement).unwrap();
        }
    }
}
