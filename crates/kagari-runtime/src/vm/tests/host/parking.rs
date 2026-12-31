use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::vm::{
    Argument, Fault, TypedRoot, Value, debug::DebugPoint, driver::DriveStatus,
    host::RETENTION_VISITS,
};

use super::{retention_fixture, run_ref};

// Ignore the separate, dynamic retention checks at Future creation and entry.
fn observe_await(point: &mut DebugPoint<'_, '_>) {
    if point.opcode() == Opcode::Await {
        RETENTION_VISITS.set(Some(Vec::new()));
    }
}

#[test]
fn host_free_park_edges_skip_retention_but_keep_component_aliases_and_watches() {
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

    assert_eq!(
        vm.drive_observed(&mut observe_await, None).unwrap(),
        DriveStatus::Waiting
    );
    let visits = RETENTION_VISITS.take().expect("reached Await");
    assert!(visits.contains(&(proxy, false)));
    assert!(visits.contains(&(awaited, false)));
    assert!(
        !visits
            .iter()
            .any(|&(slot, _)| slot == text || slot == watch)
    );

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
fn mutable_host_free_objects_skip_the_walk_but_survive_parked_collection() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["park_mutable"], &cancel);
    let handle = vm.insert_host(&schema, 12_i32).unwrap();
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let awaited = vm.heap.root_slot(pending.root()).unwrap();
    let future = run_ref(&mut vm, &factory, &[Argument::Ref(&pending)], &cancel);
    let task = vm.start_task(&future).unwrap();
    drop((future, pending));
    assert_eq!(
        vm.drive_observed(&mut observe_await, None).unwrap(),
        DriveStatus::Waiting
    );
    let visits = RETENTION_VISITS.take().expect("reached Await");
    assert!(visits.contains(&(awaited, false)));
    let slots = ["counter", "values"].map(|name| {
        let watch = vm.watch_parked(&task, 0, name).unwrap();
        let slot = vm.heap.root_slot(watch.root().unwrap().root()).unwrap();
        assert!(
            !visits.iter().any(|&(visited, _)| visited == slot),
            "{name}"
        );
        slot
    });
    // SAFETY: the watches have dropped. Inspect the parked slots only during marking.
    unsafe {
        vm.heap.collect_with_weak(&[], |marked| {
            for slot in slots {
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
fn only_never_issued_host_handles_bypass_dynamic_retention() {
    let cancel = CancellationToken::default();
    let (mut vm, [], schema) = retention_fixture(&cancel).link([], &cancel);
    let root = vm.root_string("before issuance", &cancel).unwrap();
    let slot = vm.heap.root_slot(&root).unwrap();
    vm.with_execution([0, 0], &cancel, |execution| {
        assert!(execution.host.is_some());
        RETENTION_VISITS.set(Some(Vec::new()));
        assert!(execution.check_parkable(&[slot], false).unwrap());
        assert!(RETENTION_VISITS.take().unwrap().is_empty());
    });
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    vm.with_execution([0, 0], &cancelled, |execution| {
        assert!(execution.check_parkable(&[], false).unwrap());
        assert_eq!(
            matches!(
                execution.check_parkable(&[slot], false),
                Err(Fault::Cancelled)
            ),
            EXECUTION_CANCELLATION
        );
    });

    let handle = vm.insert_host(&schema, 12_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let proxy = vm.heap.root_slot(player.root()).unwrap();
    vm.remove_host(handle).unwrap();
    vm.with_execution([0, 0], &cancel, |execution| {
        RETENTION_VISITS.set(Some(Vec::new()));
        assert!(execution.check_parkable(&[proxy, proxy], false).unwrap());
        assert_eq!(RETENTION_VISITS.take().unwrap(), [(proxy, false)]);
        assert!(matches!(
            execution.reject_host_storage(&[proxy]),
            Err(Fault::HostStorage)
        ));
    });
}
