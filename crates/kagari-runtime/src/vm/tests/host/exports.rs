use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    host::{HostBorrow, HostFault},
    native::binding::NativeFault,
    vm::{Argument, Fault, Returned, Value, aggregate::ReflectionAccessError, driver::DriveStatus},
};

use super::{assert_idle, retention_fixture, run_ref, storage_fixture};

#[test]
fn revoked_closure_result_fails_at_export_and_synchronous_reentry() {
    let cancel = CancellationToken::default();
    let (mut vm, [supply, supplied, callback], schema) =
        storage_fixture(&cancel).link(["supply", "supplied", "callback"], &cancel);
    let handle = vm.insert_host(&schema, 11_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    vm.run_named(&supply, &[Argument::Ref(&player)], &cancel)
        .unwrap();
    let returned = run_ref(&mut vm, &supplied, &[], &cancel);
    vm.with_execution([0, 0], &cancel, |execution| {
        let slot = execution.heap.root_slot(returned.root()).unwrap();
        let access = execution.host.as_ref().unwrap();
        access
            .with_reservation(handle, HostBorrow::Shared, |_| {
                assert!(matches!(
                    execution.validate_host_export(slot, schema.ty()),
                    Err(Fault::Host(HostFault::BorrowConflict))
                ));
                Ok(())
            })
            .unwrap();
        execution.validate_host_export(slot, schema.ty()).unwrap();
    });
    drop((player, returned));
    vm.remove_host(handle).unwrap();
    let replacement = vm.insert_host(&schema, 22_i32).unwrap();
    // SAFETY: only the static closure retains the old proxy; no frame is active.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.run_named(&supplied, &[], &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::StaleHandle))
            && error.location.is_some()
    ));
    let callback = run_ref(&mut vm, &callback, &[], &cancel);
    vm.with_execution([0, 0], &cancel, |execution| {
        let callable = execution.heap.root_slot(callback.root()).unwrap();
        // SAFETY: the rooted fn() -> Player is the managed callback route used
        // by from_fn. Even a named callback returns to the VM, not to Rust.
        let result = unsafe { execution.reenter(callable, &[]) }.unwrap();
        let Value::Ref(proxy) = result else { panic!("expected a managed proxy") };
        let slot = execution.heap.root_slot(proxy.root()).unwrap();
        // SAFETY: the callback result owns the proxy through this read.
        assert_eq!(unsafe { execution.heap.host_handle(slot) }, Some(handle));
        assert!(matches!(
            execution.reenter_export(&supplied, &[]),
            Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Host(HostFault::StaleHandle))
        ));
        assert_idle(execution.scratch);
    });
    vm.remove_host(replacement).unwrap();
}

#[test]
fn scoped_script_return_is_not_a_transfer_and_expired_extraction_is_stale() {
    let cancel = CancellationToken::default();
    let (mut vm, [export, make], schema) =
        storage_fixture(&cancel).link(["export_player", "make_array"], &cancel);
    let mut hp = 11_i32;
    assert!(matches!(
        vm.run_scoped_host(&schema, &mut hp, &export, &[], &cancel),
        Err(error) if matches!(error.fault, Fault::Host(HostFault::ScopedRetention))
            && error.location.as_ref().unwrap().function.declaration.name() == Some("export_player")
    ));
    assert_eq!(hp, 42);
    let Value::Ref(array) = vm
        .run_scoped_host(&schema, &mut hp, &make, &[], &cancel)
        .unwrap()
    else {
        panic!("the scoped call must return its managed array");
    };
    assert_eq!(hp, 21);
    let replacement = vm.insert_host(&schema, 99_i32).unwrap();
    // SAFETY: the array is the sole root of its expired element.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(matches!(
        vm.reflect_get_index(&array, 0, schema.ty(), &cancel),
        Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Host(HostFault::StaleHandle))
    ));
    let array_slot = vm.heap.root_slot(array.root()).unwrap();
    // SAFETY: the exact singleton array stays externally rooted.
    let slot = unsafe { vm.heap.array_ref(array_slot, 0) }.unwrap();
    // SAFETY: the root protects the expired proxy through extraction.
    let extracted = unsafe { vm.root_export(slot, schema.ty(), None) };
    assert!(matches!(
        extracted,
        Err(Fault::Host(HostFault::StaleHandle))
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    // Public admission checks explicit cancellation before reading the element.
    assert!(
        matches!(vm.reflect_get_index(&array, 0, schema.ty(), &cancelled),
        Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Cancelled))
    );
    // SAFETY: the original array still roots the selected slot. After selection
    // a stale proxy takes precedence over the optional execution exit poll.
    let stale = unsafe { vm.reflect_value(schema.ty(), Returned::Ref(slot), &cancelled) };
    assert!(matches!(stale, Err(ReflectionAccessError::Fault(error))
        if matches!(error.fault, Fault::Host(HostFault::StaleHandle))));
    // SAFETY: the outer root owns this exact array throughout registration.
    let live = unsafe { vm.reflect_value(array.ty(), Returned::Ref(array_slot), &cancelled) };
    if EXECUTION_CANCELLATION {
        assert!(
            matches!(live, Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Cancelled))
        );
    } else {
        assert!(
            matches!(live, Ok(Value::Ref(root)) if vm.heap.root_slot(root.root()).unwrap() == array_slot)
        );
    }
    vm.remove_host(replacement).unwrap();
}

#[test]
fn running_array_and_parked_tuple_watches_check_the_host_at_extraction() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["watch_only"], &cancel);
    let handle = vm.insert_host(&schema, 11_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let (pending, completion) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let future = run_ref(
        &mut vm,
        &factory,
        &[
            Argument::Ref(&player),
            Argument::Scalar(37),
            Argument::Ref(&pending),
        ],
        &cancel,
    );
    let task = vm.start_task(&future).unwrap();
    let mut items = None;
    let status = vm
        .drive_observed(
            &mut |point| {
                if point.opcode() == Opcode::Await {
                    items = Some(point.watch(0, "items").unwrap());
                }
            },
            None,
        )
        .unwrap();
    assert_eq!(status, DriveStatus::Waiting);
    let items = items.unwrap();
    let watch = vm.watch_parked(&task, 0, "wrapped").unwrap();
    let tuple = watch.root().unwrap();
    let leaves = [(tuple, 1), (items.root().unwrap(), 0)];
    for (root, index) in leaves {
        assert!(matches!(
            vm.reflect_get_index(root, index, schema.ty(), &cancel),
            Ok(Value::Ref(_))
        ));
    }
    vm.remove_host(handle).unwrap();
    for (root, index) in leaves {
        assert!(
            matches!(vm.reflect_get_index(root, index, schema.ty(), &cancel),
            Err(ReflectionAccessError::Fault(error)) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
        );
    }
    vm.with_execution([0, 0], &cancel, |execution| {
        let slot = execution.heap.root_slot(player.root()).unwrap();
        // SAFETY: the original root still owns the exact proxy, not its registration.
        let child = unsafe { execution.conversion_child(schema.ty(), Returned::Ref(slot)) };
        assert!(matches!(child, Err(Fault::Host(HostFault::StaleHandle))));
    });
    assert!(completion.complete(Value::Scalar(7)).unwrap());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        task.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(37))
    ));
}
