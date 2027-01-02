use std::thread;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::ids::FunctionRef;

use crate::{
    api::engine::Engine,
    debugger::{
        Breakpoint, DebugCommand, DebugError, DebugEvent, DebugState, InspectQuery, InspectReply,
        StopReason,
    },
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
    let code = verified.instructions(FunctionRef::new(wire)).unwrap();
    let entry = code[0].start_pc;
    let edge = code
        .iter()
        .find(|op| op.opcode == Opcode::JumpBack)
        .unwrap();
    let Operands::Jump { offset } = edge.operands else {
        panic!("expected a relative loop backedge")
    };
    let latch = edge.start_pc;
    let header = latch
        .checked_add_signed(offset.try_into().unwrap())
        .unwrap();
    assert!(entry < header && header < latch);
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
    assert_eq!((site.body_index as usize, site.pc), (wire, entry));
    endpoint
        .send(DebugCommand::SetBreakpoints(
            [entry, header, latch]
                .map(|pc| Breakpoint { pc, ..site })
                .into(),
        ))
        .unwrap();
    let mut previous = first;
    for (pc, left, total) in [(header, 4, 0), (latch, 3, 4), (header, 3, 4)] {
        endpoint.send(DebugCommand::Continue(previous)).unwrap();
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
        assert_eq!(hit, Breakpoint { pc, ..site });
        assert_ne!(id, previous);
        assert_eq!(
            endpoint.send(DebugCommand::Continue(previous)),
            Err(DebugError::StaleStop)
        );
        for (name, expected) in [("left", left), ("total", total)] {
            let query = InspectQuery::Evaluate {
                depth: 0,
                expression: name.into(),
            };
            let InspectReply::Evaluated(value) = endpoint.inspect(id, query).unwrap() else {
                panic!("expected loop binding {name}")
            };
            assert_eq!(value, expected.to_string(), "{name} at PC {pc}");
        }
        previous = id;
    }
    endpoint.send(DebugCommand::Detach).unwrap();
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
            let worker = scope.spawn(|| actor.run_entry_with_cancel(&cancel));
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
        assert_eq!(
            actor.run_entry_with_cancel(&token).unwrap().scalar::<i32>(),
            Some(12)
        );
    }
    endpoint.close();
    assert_eq!(
        actor.run_entry_with_cancel(&token).unwrap().scalar::<i32>(),
        Some(12)
    );
}
