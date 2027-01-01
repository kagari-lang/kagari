use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{ExecutionError, Program, RuntimeLimits},
    error::RuntimeErrorKind::{self, Cancelled, HostCallFailure, ScriptPanic},
};
use kagari_stdlib::{io, portable};
use std::sync::{Arc, Mutex};

const SOURCE: &str = include_str!("../fixtures/measurements/s3-heap.kgr");
const INVALIDATED: &str = "native call failed: collection changed during iteration";
const CONFLICT: &str = "native call failed: collection access conflict";

#[track_caller]
fn failure(error: ExecutionError, kind: RuntimeErrorKind, message: &str) {
    assert_eq!(error.kind(), kind);
    assert_eq!(error.to_string(), message);
}

fn exercise(program: &Program, jit: bool, active: &Mutex<CancellationToken>) {
    let check = program.bind::<(), ()>("check").unwrap();
    let attempt = program.bind::<(bool, i32), ()>("attempt").unwrap();
    let stale = program.bind::<(), ()>("stale").unwrap();
    let retry = program.bind::<(), ()>("retry").unwrap();
    let recover = program.bind::<(i32, bool), ()>("recover").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.start_backend_observation();
    actor.call(check, ()).unwrap();
    let invalidated = |error| failure(error, HostCallFailure, INVALIDATED);
    let comparison = |error| failure(error, ScriptPanic, "script panic: heap comparison");
    invalidated(actor.call(stale, ()).unwrap_err());
    // The same maximum is either appended by push or parked by pop.
    for push in [true, false] {
        // 5 cancels inside cmp; 6 cancels after a committed removal.
        for fault in 1..=if push { 5 } else { 6 } {
            let token = CancellationToken::default();
            *active.lock().unwrap() = token.clone();
            let result = actor.call_with_cancel(attempt, (push, fault), &token);
            assert_eq!(token.check().is_err(), fault >= 5);
            match fault {
                1 => comparison(result.unwrap_err()),
                2..=4 => failure(result.unwrap_err(), HostCallFailure, CONFLICT),
                _ if EXECUTION_CANCELLATION => assert_eq!(result.unwrap_err().kind(), Cancelled),
                _ => result.unwrap(),
            }
            actor.collect_idle().unwrap();
            invalidated(actor.call(stale, ()).unwrap_err());
            if fault == 1 {
                comparison(actor.call(retry, ()).unwrap_err());
            }
            let removed = fault == 6 || (!push && fault == 5 && !EXECUTION_CANCELLATION);
            actor
                .call(recover, (fault, removed))
                .unwrap_or_else(|error| panic!("push={push}, fault={fault}: {error:?}"));
        }
    }
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit > 0, jit, "{counts:?}");
    assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
}

fn check_release(program: &Program) {
    let release = program.bind::<(bool,), ()>("release").unwrap();
    let pressure = program.bind::<(u64, u64), ()>("pressure").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 48 * 1024,
        ..Default::default()
    });
    // One stale 4 KiB payload would exhaust the remaining budget before headers.
    for (clear, live) in [(false, 2), (true, 0)] {
        actor.call(release, (clear,)).unwrap();
        actor.collect_idle().unwrap();
        actor
            .call(pressure, ((44 - 4 * live) * 1024, live))
            .unwrap();
    }
}

#[test]
fn heap_comparisons_preserve_members_and_release_exclusive_access() {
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
        let image = build(&session, "memory:///s3-heap.kgr", SOURCE);
        let bytes = image.to_bytes(&cancel).unwrap();
        for input in [image.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            exercise(&program, jit, &active);
            check_release(&program);
        }
    }
}
