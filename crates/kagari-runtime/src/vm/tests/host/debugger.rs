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
        DebugCommand, DebugEndpoint, DebugEvent, InspectPolicy, InspectQuery, InspectReply, Page,
        ThreadState,
    },
    host::HostFault,
    vm::{
        Argument, Execution, Fault, RuntimeLimits, Value, Vm, driver::DriveStatus,
        parking::ParkedChain,
    },
};

use super::{link_fixture, retention_fixture, run_ref};

pub(super) fn inspect_restored(
    exec: &mut Execution<'_>,
    chain: &ParkedChain,
    endpoint: DebugEndpoint,
) {
    exec.scratch.clear();
    chain.restore(exec).unwrap();
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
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
        assert_eq!(player.value, "<unavailable>");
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
        assert_eq!(variables[1].value, "<unavailable>");
        endpoint.send(DebugCommand::Continue(id)).unwrap();
    });
    exec.debug_trap(&Fault::InvalidCompletion, 0);
    client.join().unwrap();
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
