use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    debugger::{
        DebugCommand, DebugEvent, InspectPolicy, InspectQuery, InspectReply, Page, StopReason,
        ThreadState,
    },
    host::{HostBorrow, HostFault, store::loans::HostLoans},
    vm::{
        Argument, Execution, Fault, RuntimeLimits, TypedRoot, Value, Vm, driver::DriveStatus,
        scratch::Scratch,
    },
};

use super::{AuthoredHost, link_fixture, retention_fixture, run_ref};

#[test]
fn restored_watch_only_proxy_and_component_report_expiry_without_getters() {
    let cancel = CancellationToken::default();
    let (mut vm, [factory], schema) = retention_fixture(&cancel).link(["watch_only"], &cancel);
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
    let endpoint = vm.listen_debugger(InspectPolicy {
        host_getters: true,
        ..Default::default()
    });
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    assert!(completion.complete(Value::Scalar(7)).unwrap());
    let client = thread::spawn(move || {
        let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
            panic!()
        };
        let page = Page {
            start: 0,
            count: 16,
        };
        let InspectReply::Variables { total, variables } = endpoint
            .inspect(id, InspectQuery::Locals { depth: 0, page })
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(total, variables.len());
        let local = |name: &str| variables.iter().find(|var| var.name == name).unwrap();
        let player = local("player");
        assert_eq!(player.value, "<unavailable: revoked>");
        assert!(!player.writable && player.children == 0);
        assert_eq!(local("marker").value, "37");
        let InspectReply::Variables { variables, .. } = endpoint
            .inspect(
                id,
                InspectQuery::Children {
                    parent: local("wrapped").handle,
                    page,
                    invoke_getters: false,
                },
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(variables.len(), 2);
        assert_eq!(variables[0].children, 2);
        assert_eq!(variables[1].value, "<unavailable: revoked>");
        endpoint.send(DebugCommand::Continue(id)).unwrap();
    });
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    client.join().unwrap();
    assert!(matches!(
        task.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(37))
    ));
}

#[test]
fn scoped_proxy_is_borrowed_only_while_the_unique_host_loan_is_live() {
    let cancel = CancellationToken::default();
    let authored = AuthoredHost::compile(&cancel);
    let reads = Arc::new(AtomicUsize::new(0));
    let calls = reads.clone();
    let (bindings, schema) = authored.install(
        move |_| {
            calls.fetch_add(1, Ordering::Relaxed);
        },
        |_, _| panic!("unexpected setter"),
    );
    let linked = link_fixture(authored.verify(&cancel), bindings, &cancel);
    let read = linked.bind_export("read").unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let read = vm.select_named(&read, &cancel).unwrap();
    let endpoint = vm.listen_debugger(InspectPolicy {
        host_getters: true,
        ..Default::default()
    });
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || {
        let mut hp = 73_i32;
        vm.host
            .as_mut()
            .unwrap()
            .scope_host(&schema, &mut hp, |access, scoped| {
                let handle = access.admit_scoped(&scoped, schema.ty()).unwrap();
                let slot = vm.heap.alloc_host_handle(handle).unwrap();
                // SAFETY: the scoped proxy is freshly allocated on this actor, before any poll.
                let proxy = TypedRoot {
                    ty: schema.ty().clone(),
                    root: unsafe { vm.heap.root(slot) }.unwrap(),
                };
                // Hold the same reservation as a reentrant Host call without ever
                // exporting the scoped argument as a durable HostRoot.
                let mut loans = HostLoans::new(1).unwrap();
                loans
                    .admit(&access, handle, schema.ty(), Some(HostBorrow::Unique))
                    .unwrap();
                let mut exec = Execution {
                    actor_data: &mut vm.actor_data,
                    conversion_limits: vm.conversion_limits,
                    native: None,
                    observation: None,
                    tasks: None,
                    image: &vm.view.revision,
                    scratch: &mut Scratch::default(),
                    heap: &mut vm.heap,
                    statics: &mut vm.statics,
                    limits: vm.limits,
                    cancel: &cancel,
                    host: Some(access),
                    debugger: vm.debugger.as_deref_mut(),
                    before_instruction: None,
                };
                let args = [Argument::Ref(&proxy)];
                let Err(error) = exec.run(read, &args) else {
                    panic!("scoped read bypassed the unique loan")
                };
                assert!(matches!(
                    error.fault,
                    Fault::Host(HostFault::BorrowConflict)
                ));
                loans.release(exec.host.as_ref().unwrap());
                assert!(matches!(exec.run(read, &args), Ok(Value::Scalar(73))));
            })
            .unwrap();
        assert_eq!(hp, 73);
    });
    let DebugEvent::Stopped {
        id,
        reason: StopReason::Pause,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("expected a pause before the scoped read")
    };
    let page = Page { start: 0, count: 4 };
    let InspectReply::Variables { variables, .. } = endpoint
        .inspect(id, InspectQuery::Locals { depth: 0, page })
        .unwrap()
    else {
        panic!("expected scoped locals")
    };
    let player = variables.iter().find(|v| v.name == "player").unwrap();
    assert_eq!(player.value, "<unavailable: borrowed>");
    assert!(!player.writable && player.children == 0);
    let query = InspectQuery::Children {
        parent: player.handle,
        page,
        invoke_getters: true,
    };
    assert!(matches!(
        endpoint.inspect(id, query),
        Ok(InspectReply::Variables { total: 0, variables }) if variables.is_empty()
    ));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    worker.join().unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[test]
fn resumed_proxy_cannot_inspect_the_replacement_after_revocation() {
    let cancel = CancellationToken::default();
    let authored = retention_fixture(&cancel);
    let reads = Arc::new(AtomicUsize::new(0));
    let calls = reads.clone();
    let (bindings, schema) = authored.install(
        move |_| {
            calls.fetch_add(1, Ordering::Relaxed);
        },
        |_, _| panic!("revoked proxy reached the setter"),
    );
    let linked = link_fixture(authored.verify(&cancel), bindings, &cancel);
    let update = linked.bind_export("update_after_wait").unwrap();
    let probe = linked.bind_export("park_mutable").unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    let handle = vm.insert_host(&schema, 13_i32).unwrap();
    let player = vm.host_root(handle, schema.ty()).unwrap();
    let (gate, done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
    let cold = run_ref(
        &mut vm,
        &update,
        &[Argument::Ref(&player), Argument::Ref(&gate)],
        &cancel,
    );
    let task = vm.start_task(&cold).unwrap();
    drop((cold, gate, player));
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Waiting);
    let endpoint = vm.listen_debugger(InspectPolicy {
        host_getters: true,
        ..Default::default()
    });
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || {
        let (gate, _done) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        drop(run_ref(&mut vm, &probe, &[Argument::Ref(&gate)], &cancel));
        vm
    });
    let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
        panic!()
    };
    let page = Page { start: 0, count: 8 };
    let InspectReply::Threads { threads, .. } =
        endpoint.inspect(id, InspectQuery::Threads(page)).unwrap()
    else {
        panic!()
    };
    let waiting = threads
        .iter()
        .find(|t| t.state == ThreadState::Waiting)
        .unwrap()
        .id;
    let stack = |id| {
        let InspectReply::Stack { frames, .. } = endpoint
            .inspect(
                id,
                InspectQuery::ThreadStack {
                    thread: waiting,
                    page,
                },
            )
            .unwrap()
        else {
            panic!()
        };
        frames[0].activation
    };
    let activation = stack(id);
    let InspectReply::Variables { variables, .. } = endpoint
        .inspect(
            id,
            InspectQuery::ThreadLocals {
                thread: waiting,
                depth: 0,
                page,
            },
        )
        .unwrap()
    else {
        panic!()
    };
    let player = variables.iter().find(|v| v.name == "player").unwrap();
    assert_eq!(player.value, "<unavailable: host>");
    assert!(matches!(
        endpoint.inspect(
            id,
            InspectQuery::Children {
                parent: player.handle,
                page,
                invoke_getters: true
            }
        ),
        Ok(InspectReply::Variables { total: 0, .. })
    ));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    let mut vm = worker.join().unwrap();
    vm.remove_host(handle).unwrap();
    let replacement = vm.insert_host(&schema, 99_i32).unwrap();
    assert_ne!(replacement, handle);
    assert!(done.complete(Value::Scalar(7)).unwrap());
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || vm.drive_watched(None));
    let DebugEvent::Stopped { id, thread, .. } = endpoint.recv().unwrap() else {
        panic!("unexpected log output")
    };
    assert_eq!(thread, waiting);
    assert_eq!(stack(id), activation);
    let InspectReply::Variables { variables, .. } = endpoint
        .inspect(id, InspectQuery::Locals { depth: 0, page })
        .unwrap()
    else {
        panic!("expected the resumed frame's locals")
    };
    let proxy = variables.iter().find(|v| v.name == "player").unwrap();
    assert_eq!(proxy.value, "<unavailable: revoked>");
    assert!(!proxy.writable);
    assert_eq!(proxy.children, 0);
    let InspectReply::Variables { total, variables } = endpoint
        .inspect(
            id,
            InspectQuery::Children {
                parent: proxy.handle,
                page,
                invoke_getters: true,
            },
        )
        .unwrap()
    else {
        panic!("expected no accessible fields")
    };
    assert_eq!((total, variables.len()), (0, 0));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    endpoint.send(DebugCommand::Continue(id)).unwrap();
    assert_eq!(worker.join().unwrap().unwrap(), DriveStatus::Idle);
    assert!(
        matches!(task.outcome().unwrap().as_ref(), Err(error) if matches!(error.fault, Fault::Host(HostFault::StaleHandle)))
    );
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}
