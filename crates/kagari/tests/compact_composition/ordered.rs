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
