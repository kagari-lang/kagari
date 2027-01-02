use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{DriveStatus, ExecutionError, Program, RuntimeLimits},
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

fn check_uncommitted_push(program: &Program) {
    let seed = program.bind::<(), ()>("full_heap").unwrap();
    let grow = program.bind::<(), ()>("grow_heap").unwrap();
    let clean = program.bind::<(), i32>("clean_heap").unwrap();
    // Old and new reference buffers alone need 12 KiB together.
    let mut limited = program.runtime(RuntimeLimits {
        max_heap_bytes: 10 * 1024,
        ..Default::default()
    });
    limited.call(seed, ()).unwrap();
    limited.collect_idle().unwrap();
    let error = limited.call(grow, ()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        error.location().unwrap().function().declaration.name(),
        Some("grown_buffer")
    );
    limited.collect_idle().unwrap();
    assert_eq!(limited.call(clean, ()).unwrap(), 0);
    if EXECUTION_CANCELLATION {
        let mut actor = program.runtime(Default::default());
        actor.call(seed, ()).unwrap();
        let task = actor
            .submit(
                program.bind_async::<(), ()>("interrupt_growth").unwrap(),
                (),
            )
            .unwrap();
        let mut cancelled = false;
        let status = actor
            .drive_observed(&mut |point| {
                let site = point.site(0).unwrap();
                if site.pc == 0 && site.function.declaration.name() == Some("grown_buffer") {
                    cancelled = true;
                    task.cancel();
                }
            })
            .unwrap();
        assert!(cancelled);
        assert_eq!(status, DriveStatus::Idle);
        assert_eq!(
            task.outcome().unwrap().result().unwrap_err().kind(),
            Cancelled
        );
        actor.collect_idle().unwrap();
        assert_eq!(actor.call(clean, ()).unwrap(), 0);
    }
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
            check_uncommitted_push(&program);
            check_release(&program);
        }
    }
}
