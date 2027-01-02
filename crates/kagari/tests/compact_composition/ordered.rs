use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{DriveStatus, ExecutionError, Program, RuntimeLimits},
    error::RuntimeErrorKind::{self, Cancelled, HostCallFailure, ScriptPanic},
};
use kagari_stdlib::{io, portable};
use std::sync::{Arc, Mutex};

const SOURCE: &str = include_str!("../fixtures/measurements/s3-ordered.kgr");

const REBUILD: &str = include_str!("../fixtures/measurements/ordered-rebuild.kgr");

#[cfg(feature = "debugger")]
mod rebuild {
    use kagari::engine::source::{ArtifactOptions, SourceSession, export};
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::word::{Opcode, Operands};
    use kagari_exec::ids::FunctionRef;
    use kagari_runtime::{
        debugger::{DebugCommand, DebugEvent, StopReason},
        error::RuntimeErrorKind,
    };
    use kagari_source::source::SourceFile;
    use kagari_stdlib::portable;
    use std::thread;

    #[test]
    fn debugger_cancellation_between_stores_releases_the_outer_guard() {
        let cancel = CancellationToken::default();
        let session = SourceSession::standard(None, &cancel).unwrap();
        let source = super::REBUILD;
        let checked = session
            .compile_source(SourceFile::new("memory:///ordered-rebuild.kgr", source))
            .unwrap();
        let (verified, _) = export(&checked, ArtifactOptions::default().debuggable())
            .unwrap()
            .into_parts();
        let body = verified
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some("rebuild"))
            .unwrap();
        let writes: Vec<_> = verified
            .instructions(FunctionRef::new(body))
            .unwrap()
            .iter()
            .filter_map(|op| {
                let Operands::StructFieldWrite { field, .. } = op.operands else {
                    return None;
                };
                Some((op.start_pc, op.opcode, field))
            })
            .collect();
        // Stop after both arrays have changed, before publishing the counts.
        let [
            (.., Opcode::SetStructFieldRef, 1),
            (.., Opcode::SetStructFieldRef, 2),
            (pc, Opcode::SetStructFieldScalar, 3),
            (.., Opcode::SetStructFieldScalar, 5),
            (.., Opcode::SetStructFieldScalar, 4),
            (.., Opcode::SetStructFieldScalar, 6),
        ] = writes[..]
        else {
            panic!("expected rows, buckets, used, indexed, length and revision: {writes:?}")
        };
        let program = portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
            .link(verified, &cancel)
            .unwrap();
        let mut actor = program.runtime(Default::default());
        actor
            .call(program.bind::<(), ()>("seed").unwrap(), ())
            .unwrap();
        let grow = program.bind::<(), ()>("grow").unwrap();
        let mut target = None;
        actor
            .debug_sites(&cancel, |at, source, _| {
                if at.body_index as usize == body && at.pc == pc {
                    assert!(source.unwrap().uri.ends_with("/hash/ordered.kgr"));
                    assert!(target.replace(at).is_none());
                }
            })
            .unwrap();
        let target = target.unwrap();
        let endpoint = actor.listen_debugger();
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint
            .send(DebugCommand::SetBreakpoints(vec![target]))
            .unwrap();
        thread::scope(|scope| {
            let worker = scope.spawn(|| actor.call_with_cancel(grow, (), &cancel));
            let event = loop {
                if let Some(event) = endpoint.try_recv().unwrap() {
                    break event;
                }
                assert!(!worker.is_finished(), "missed rebuild breakpoint");
                thread::yield_now();
            };
            cancel.cancel();
            let error = worker.join().unwrap().unwrap_err();
            assert!(
                matches!(event, DebugEvent::Stopped {site, reason: StopReason::Breakpoint, ..} if site == target)
            );
            assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
            let site = error.location().unwrap();
            assert_eq!(site.function().declaration.name(), Some("rebuild"));
            assert_eq!(site.word_pc(), pc);
        });
        endpoint.close();
        actor.collect_idle().unwrap();
        actor
            .call(program.bind::<(), ()>("old_entries").unwrap(), ())
            .unwrap();
        // A debugger abort need not restore the pending key. Exercise guarded
        // access and fresh storage after unwinding, not transactional rollback.
        actor
            .call(program.bind::<(), ()>("reuse").unwrap(), ())
            .unwrap();
        actor.collect_idle().unwrap();
    }
}

#[test]
fn cooperative_cancellation_preserves_rebuild_contents_and_revision() {
    if !EXECUTION_CANCELLATION {
        return;
    }
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let image = build(&session, "memory:///ordered-rebuild.kgr", REBUILD);
    let bytes = image.to_bytes(&cancel).unwrap();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    for input in [image.into_parts().0, load(&bytes, &cancel)] {
        let program = engine.link(input, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        actor
            .call(program.bind::<(), ()>("seed").unwrap(), ())
            .unwrap();
        let task = actor
            .submit(program.bind_async::<(), ()>("grow_task").unwrap(), ())
            .unwrap();
        let mut edge = None;
        let status = actor
            .drive_observed(&mut |point| {
                let op = point.opcode();
                if matches!(op, Opcode::JumpBack | Opcode::JumpBackLong)
                    || op.loop_control().is_some()
                {
                    let site = point.location(0).unwrap();
                    if site.function().declaration.name() == Some("rebuild") {
                        assert!(edge.replace(site).is_none());
                        task.cancel();
                    }
                }
            })
            .unwrap();
        assert_eq!(status, DriveStatus::Idle);
        let edge = edge.expect("must cancel in private rebuild loop");
        let outcome = task.outcome().unwrap();
        let error = outcome.result().unwrap_err();
        assert_eq!(error.kind(), Cancelled);
        let site = error.location().unwrap();
        assert_eq!(site.function(), edge.function());
        assert_eq!(site.word_pc(), edge.word_pc());
        actor.collect_idle().unwrap();
        actor
            .call(program.bind::<(), ()>("old_entries").unwrap(), ())
            .unwrap();
        let len = actor
            .call(program.bind::<(), u64>("length").unwrap(), ())
            .unwrap();
        let value = actor
            .call(program.bind::<(), i32>("value").unwrap(), ())
            .unwrap();
        let position = actor
            .call(program.bind::<(), i32>("position").unwrap(), ())
            .unwrap();
        let at_end = actor
            .call(program.bind::<(), bool>("at_end").unwrap(), ())
            .unwrap();
        actor
            .call(program.bind::<(), ()>("cursor").unwrap(), ())
            .unwrap();
        assert_eq!((len, value, position, at_end), (6, -1, -1, false));
        actor
            .call(program.bind::<(), ()>("reuse").unwrap(), ())
            .unwrap();
    }
}

#[track_caller]
fn failure(error: ExecutionError, kind: RuntimeErrorKind, message: &str) {
    assert_eq!(error.kind(), kind);
    assert_eq!(error.to_string(), message);
}

fn exercise(program: &Program, jit: bool, active: &Mutex<CancellationToken>) {
    let check = program.bind::<(), ()>("check").unwrap();
    let edit = program.bind::<(i32,), ()>("edit").unwrap();
    let stale = program.bind::<(bool,), ()>("stale").unwrap();
    let attempt = program.bind::<(bool, i32), ()>("attempt").unwrap();
    let recover = program.bind::<(bool, bool), ()>("recover").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.start_backend_observation();
    actor.call(check, ()).unwrap();
    let oversized = program.bind::<(bool,), ()>("oversized").unwrap();
    for ordered in [false, true] {
        failure(
            actor.call(oversized, (ordered,)).unwrap_err(),
            HostCallFailure,
            "native call failed: collection index out of bounds",
        );
    }
    let invalidated = |error| {
        failure(
            error,
            HostCallFailure,
            "native call failed: collection changed during iteration",
        );
    };
    for mode in 0..=3 {
        actor.call(edit, (mode,)).unwrap();
        for set in [false, true] {
            invalidated(actor.call(stale, (set,)).unwrap_err());
        }
    }
    for set in [false, true] {
        for fault in 1..=5 {
            let token = CancellationToken::default();
            *active.lock().unwrap() = token.clone();
            let result = actor.call_with_cancel(attempt, (set, fault), &token);
            assert_eq!(token.check().is_err(), fault >= 4);
            match fault {
                1 => failure(
                    result.unwrap_err(),
                    ScriptPanic,
                    "script panic: ordered hash",
                ),
                2 => failure(
                    result.unwrap_err(),
                    ScriptPanic,
                    "script panic: ordered equality",
                ),
                3 => failure(
                    result.unwrap_err(),
                    HostCallFailure,
                    "native call failed: collection access conflict",
                ),
                _ if EXECUTION_CANCELLATION => assert_eq!(result.unwrap_err().kind(), Cancelled),
                _ => result.unwrap(),
            }
            actor.collect_idle().unwrap();
            // 4 requests cancellation inside equality; 5 only after shift_remove returns.
            let removed = fault == 5 || (fault == 4 && !EXECUTION_CANCELLATION);
            if removed {
                invalidated(actor.call(stale, (set,)).unwrap_err());
            }
            actor
                .call(recover, (set, removed))
                .unwrap_or_else(|error| panic!("set={set}, fault={fault}: {error:?}"));
        }
    }
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit > 0, jit, "{counts:?}");
    assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");

    if !EXECUTION_CANCELLATION {
        return;
    }
    let shift = program
        .bind_async::<(bool,), ()>("interrupt_shift")
        .unwrap();
    for set in [false, true] {
        // Interrupt after repairing 20's position, before repairing 40's.
        let task = actor.submit(shift, (set,)).unwrap();
        let mut edge = None;
        let status = actor
            .drive_observed(&mut |point| {
                let op = point.opcode();
                if matches!(op, Opcode::JumpBack | Opcode::JumpBackLong)
                    || op.loop_control().is_some()
                {
                    let site = point.location(0).unwrap();
                    if site.function().declaration.name() == Some("finish_index") {
                        assert!(edge.replace(site).is_none());
                        task.cancel();
                    }
                }
            })
            .unwrap();
        assert_eq!(status, DriveStatus::Idle);
        let edge = edge.expect("shift must repair two positions");
        let outcome = task.outcome().unwrap();
        let error = outcome.result().unwrap_err();
        assert_eq!(error.kind(), Cancelled);
        let site = error.location().unwrap();
        assert_eq!(site.function(), edge.function());
        assert_eq!(site.word_pc(), edge.word_pc());
        actor.collect_idle().unwrap();
        invalidated(actor.call(stale, (set,)).unwrap_err());
        actor.call(recover, (set, true)).unwrap();
    }
}

fn check_release(program: &Program) {
    let release = program.bind::<(bool,), ()>("release").unwrap();
    let pressure = program.bind::<(u64, u64), ()>("pressure").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 48 * 1024,
        ..Default::default()
    });
    // A single retained 4 KiB array would leave no room for headers.
    for (clear, live) in [(false, 2), (true, 0)] {
        actor.call(release, (clear,)).unwrap();
        actor.collect_idle().unwrap();
        actor
            .call(pressure, ((44 - 4 * live) * 1024, live))
            .unwrap();
    }
}

#[test]
fn ordered_hash_edits_preserve_positions_and_release_probe_guards() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let active = Arc::new(Mutex::new(CancellationToken::default()));
    for (engine, jit) in engines(|| {
        let signal = Arc::clone(&active);
        let output = io::bindings(move |text, suffix| {
            assert_eq!((text, suffix), ("cancel", ""));
            signal.lock().unwrap().cancel();
            Ok(())
        });
        portable::installation(
            portable::InstallationOptions {
                output: Some(output),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap()
        .into_engine()
    }) {
        let image = build(&session, "memory:///s3-ordered.kgr", SOURCE);
        let bytes = image.to_bytes(&cancel).unwrap();
        for input in [image.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            exercise(&program, jit, &active);
            check_release(&program);
        }
    }
}
