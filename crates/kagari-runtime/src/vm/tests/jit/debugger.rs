use std::{sync::Arc, thread};

use crate::{
    debugger::{Breakpoint, DebugCommand, DebugEvent, DebugState, StopReason},
    vm::{
        RuntimeLimits, Value, Vm,
        driver::{DriveStatus, join::JoinValue},
        publication::SharedProgram,
    },
};

use super::branches;

#[test]
fn listening_and_detached_private_branches_leave_shared_peer_jit_enabled() {
    let (image, identity) = branches::program();
    let factory = image.bind_export("branch").unwrap();
    let site = Breakpoint {
        image_id: image.revision.image_id(),
        body_index: identity.index() as u32,
        pc: 0,
    };
    let shared = Arc::new(SharedProgram::new(image));
    let mut watched = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut peer = Vm::actor(shared, RuntimeLimits::default());
    let (pair, gates) = branches::start_pair(&mut watched, &factory);
    let (peer_pair, peer_gates) = branches::start_pair(&mut peer, &factory);
    let endpoint = watched.listen_debugger(Default::default());
    assert_eq!(watched.drive_watched(None).unwrap(), DriveStatus::Waiting);
    assert_eq!(watched.jit_entries(), 0);
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint
        .send(DebugCommand::SetBreakpoints(vec![site]))
        .unwrap();
    for (a, b) in gates.into_iter().zip(peer_gates) {
        assert!(a.complete(Value::Scalar(3)).unwrap());
        assert!(b.complete(Value::Scalar(5)).unwrap());
    }
    let worker = thread::spawn(move || {
        assert_eq!(watched.drive_watched(None).unwrap(), DriveStatus::Idle);
        assert_eq!(watched.jit_entries(), 0);
    });
    let DebugEvent::Stopped {
        site: hit,
        reason,
        frame_count,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("unexpected log output")
    };
    assert_eq!(
        (hit, reason, frame_count),
        (site, StopReason::Breakpoint, 2)
    );
    assert_eq!(peer.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert_eq!(peer.jit_entries(), 4);
    assert!(pair.outcome().is_none());
    endpoint.send(DebugCommand::Detach).unwrap();
    worker.join().unwrap();
    assert_eq!(endpoint.state(), DebugState::Disabled);
    for (joined, expected) in [(pair, [20, 28]), (peer_pair, [22, 30])] {
        let outcome = joined.outcome().unwrap();
        let Ok(JoinValue::Pair([Value::Scalar(left), Value::Scalar(right)])) = outcome.as_ref()
        else {
            panic!("expected two scalar results");
        };
        assert_eq!([*left, *right], expected);
    }
}
