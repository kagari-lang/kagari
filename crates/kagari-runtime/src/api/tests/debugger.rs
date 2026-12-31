use std::{collections::BTreeSet, thread};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::ids::FunctionRef;

use crate::{
    api::engine::Engine,
    debugger::{Breakpoint, DebugCommand, DebugError, DebugEvent, DebugState, StopReason},
    vm::{Fault, RuntimeLimits},
};

use super::{compile, stripped};

const SCALAR: &str = include_str!("../../../tests/fixtures/compact-kernel-entry-scalar.kgr");
const LOOP: &str = include_str!("../../../tests/fixtures/execution/self-tail.kgr");

#[test]
fn sync_pause_and_continue_admit_only_one_dynamic_visit() {
    let cancel = CancellationToken::default();
    let verified = stripped(compile("self-tail.kgr", LOOP, &cancel), &cancel);
    let wire = verified
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("scalar_loop"))
        .unwrap();
    let pcs: Vec<_> = verified
        .instructions(FunctionRef::new(wire))
        .unwrap()
        .iter()
        .map(|op| op.start_pc)
        .collect();
    let program = Engine::default().link(verified, &cancel).unwrap();
    let sum = program.bind::<(i64, i64), i64>("scalar_loop").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let endpoint = actor.listen_debugger();
    assert_eq!(endpoint.state(), DebugState::Listening);
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::Pause).unwrap();
    let worker = thread::spawn(move || actor.call(sum, (4, 0)));
    let DebugEvent::Stopped {
        id: first,
        site,
        reason,
        frame_count,
        ..
    } = endpoint.recv().unwrap()
    else {
        panic!("unexpected log output")
    };
    assert_eq!(reason, StopReason::Pause);
    assert_eq!(frame_count, 1);
    assert_eq!(site.pc, pcs[0]);
    endpoint
        .send(DebugCommand::SetBreakpoints(
            pcs.iter().map(|&pc| Breakpoint { pc, ..site }).collect(),
        ))
        .unwrap();
    endpoint.send(DebugCommand::Continue(first)).unwrap();
    let mut visits = BTreeSet::from([site.pc]);
    loop {
        let DebugEvent::Stopped {
            id,
            site: hit,
            reason,
            ..
        } = endpoint.recv().unwrap()
        else {
            panic!("unexpected log output")
        };
        assert_eq!(reason, StopReason::Breakpoint);
        assert_eq!(hit, Breakpoint { pc: hit.pc, ..site });
        assert!(pcs.contains(&hit.pc));
        assert_ne!(id, first);
        assert_eq!(
            endpoint.send(DebugCommand::Continue(first)),
            Err(DebugError::StaleStop)
        );
        if !visits.insert(hit.pc) {
            assert!(visits.len() > 1, "Continue repeated the paused instruction");
            endpoint.send(DebugCommand::Detach).unwrap();
            break;
        }
        endpoint.send(DebugCommand::Continue(id)).unwrap();
    }
    assert_eq!(worker.join().unwrap().unwrap(), 10);
    assert_eq!(endpoint.state(), DebugState::Disabled);
}

#[test]
fn stopped_sync_entry_wakes_on_effective_cancellation_without_automatic_polls() {
    let token = CancellationToken::default();
    let draft = compile("compact-kernel-entry-scalar.kgr", SCALAR, &token);
    let program = Engine::default()
        .link(stripped(draft, &token), &token)
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let endpoint = actor.listen_debugger();
    endpoint.send(DebugCommand::Attach).unwrap();
    endpoint.send(DebugCommand::SetBreakOnTrap(true)).unwrap();
    for expire in [false, true] {
        let cancel = CancellationToken::default();
        let watchdog = actor.arm_watchdog();
        endpoint.send(DebugCommand::Pause).unwrap();
        thread::scope(|scope| {
            let worker = scope.spawn(|| actor.run_entry(&cancel));
            let DebugEvent::Stopped { id, .. } = endpoint.recv().unwrap() else {
                panic!("unexpected log output")
            };
            if expire {
                watchdog.expire();
            } else {
                cancel.cancel();
            }
            assert!(
                matches!(worker.join().unwrap(), Err(error) if matches!(error.fault, Fault::Cancelled))
            );
            assert_eq!(
                endpoint.send(DebugCommand::Continue(id)),
                Err(DebugError::StaleStop)
            );
        });
        assert_eq!(cancel.check().is_ok(), expire);
        assert_eq!(actor.run_entry(&token).unwrap().scalar::<i32>(), Some(12));
    }
    endpoint.close();
    assert_eq!(actor.run_entry(&token).unwrap().scalar::<i32>(), Some(12));
}
