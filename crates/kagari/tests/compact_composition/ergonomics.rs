//! Standard library behavior before and after stripped Compact delivery.
use super::stripped::{engines, load};
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{
        CallParameters, CallResult, ExecutionError, Program, Runtime, RuntimeLimits, TypedFunc,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use rstest::rstest;
use std::{fs, path::Path};

const CONFLICT: &str = "native call failed: collection access conflict";
const INVALIDATED: &str = "native call failed: collection changed during iteration";

#[track_caller]
fn call<A: CallParameters, R: CallResult>(
    actor: &mut Runtime,
    jit: bool,
    function: TypedFunc<A, R>,
    args: A::Arguments<'_>,
) -> Result<R, ExecutionError> {
    actor.start_backend_observation();
    let result = actor.call(function, args);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit > 0, jit, "{counts:?}");
    assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
    result
}

fn exercise(name: &str, verify: impl Fn(&Program, &mut Runtime, bool)) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/measurements")
        .join(name);
    let source = fs::read_to_string(path).unwrap_or_else(|error| panic!("{name}: {error}"));
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(format!("memory:///{name}"), source))
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let artifact = export(&checked, Default::default()).unwrap();
        let bytes = artifact.to_bytes(&cancel).unwrap();
        for input in [artifact.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            let check = program.bind::<(), bool>("check").unwrap();
            let mut actor = program.runtime(Default::default());
            assert!(call(&mut actor, jit, check, ()).unwrap(), "{name}");
            verify(&program, &mut actor, jit);
        }
    }
}

#[rstest]
#[case::bits("s1-bits.kgr")]
#[case::iter("s1-iter.kgr")]
#[case::text("s1-text.kgr")]
fn checks(#[case] name: &str) {
    exercise(name, |_, _, _| {});
}

#[test]
fn bit_set_cursor_invalidation_and_growth_bounds() {
    exercise("s3-bits.kgr", |program, actor, jit| {
        let trap = program.bind::<(i32,), ()>("trap").unwrap();
        let recovered = program.bind::<(i32,), bool>("recovered").unwrap();
        for mode in 0..=5 {
            let error = call(actor, jit, trap, (mode,)).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            let expected = if mode < 4 {
                INVALIDATED
            } else {
                "native call failed: collection index out of bounds"
            };
            assert_eq!(error.to_string(), expected, "{mode}");
            assert!(call(actor, jit, recovered, (mode,)).unwrap(), "{mode}");
        }
        let mut tight = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        let error = call(&mut tight, jit, trap, (6,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(error.to_string(), "actor managed heap limit exceeded");
        tight.collect_idle().unwrap();
        assert!(call(&mut tight, jit, recovered, (6,)).unwrap());
    });
}

#[test]
fn sequence_traps_preserve_committed_edits_and_release_guards() {
    exercise("s1-sequences.kgr", |program, actor, jit| {
        let trap = program.bind::<(i32,), ()>("trap").unwrap();
        let recovered = program.bind::<(i32,), bool>("recovered").unwrap();
        for mode in 0..=12 {
            let message = match mode {
                0..=2 => "native call failed: collection index out of bounds",
                3..=7 => CONFLICT,
                _ => INVALIDATED,
            };
            let error = call(actor, jit, trap, (mode,)).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{mode}");
            assert_eq!(error.to_string(), message, "{mode}");
            assert!(call(actor, jit, recovered, (mode,)).unwrap(), "{mode}");
        }
    });
}

#[test]
fn map_callbacks_release_guards_and_insertions_invalidate_live_cursors() {
    exercise("s1-map.kgr", |program, actor, jit| {
        let attempt = program.bind::<(bool, bool), ()>("attempt").unwrap();
        let recover = program.bind::<(), bool>("recover").unwrap();
        let invalidated = program.bind::<(bool,), ()>("invalidated").unwrap();
        for update in [false, true] {
            for write in [false, true] {
                let args = (update, write);
                let error = call(actor, jit, attempt, args).unwrap_err();
                let (kind, message) = if write {
                    (RuntimeErrorKind::HostCallFailure, CONFLICT)
                } else {
                    (
                        RuntimeErrorKind::ScriptPanic,
                        "script panic: map callback failed",
                    )
                };
                assert_eq!(error.kind(), kind, "{args:?}");
                assert_eq!(error.to_string(), message, "{args:?}");
                assert!(call(actor, jit, recover, ()).unwrap(), "{args:?}");
            }
        }
        for keys in [false, true] {
            let error = call(actor, jit, invalidated, (keys,)).unwrap_err();
            assert_eq!(
                error.kind(),
                RuntimeErrorKind::HostCallFailure,
                "keys={keys}"
            );
            assert_eq!(error.to_string(), INVALIDATED, "keys={keys}");
        }
    });
}

#[test]
fn numeric_failures_distinguish_assertions_panics_and_rejected_draws() {
    exercise("s1-utilities.kgr", |program, actor, jit| {
        let tolerance = "script panic: approx_eq requires finite nonnegative tolerances";
        let delta = "script panic: move_towards requires a nonnegative delta";
        for (name, kind, message) in [
            (
                "bad_assertion",
                RuntimeErrorKind::AssertionFailed,
                "assertion failed: assert_approx_eq failed",
            ),
            (
                "bad_tolerance",
                RuntimeErrorKind::AssertionFailed,
                "assertion failed: assert_approx_eq requires finite nonnegative tolerances",
            ),
            ("bad_abs", RuntimeErrorKind::ScriptPanic, tolerance),
            ("bad_rel", RuntimeErrorKind::ScriptPanic, tolerance),
            (
                "overflow_weights",
                RuntimeErrorKind::ScriptPanic,
                "script panic: weight sum overflow",
            ),
            ("negative_delta", RuntimeErrorKind::ScriptPanic, delta),
            ("nan_delta", RuntimeErrorKind::ScriptPanic, delta),
        ] {
            let fail = program.bind::<(), ()>(name).unwrap();
            let error = call(actor, jit, fail, ()).unwrap_err();
            assert_eq!(error.kind(), kind, "{name}");
            assert_eq!(error.to_string(), message, "{name}");
        }

        let sample = program.bind::<(u64, u64), u64>("sample").unwrap();
        let next_word = program.bind::<(), u64>("next_word").unwrap();
        assert_eq!(
            call(actor, jit, next_word, ()).unwrap(),
            0x5317_5d61_490b_23df
        );
        for bounds in [(7, 7), (u64::MAX, 0)] {
            let mut fresh = program.runtime(Default::default());
            let error = call(&mut fresh, jit, sample, bounds).unwrap_err();
            assert_eq!(
                error.kind(),
                RuntimeErrorKind::HostCallFailure,
                "{bounds:?}"
            );
            assert_eq!(
                error.to_string(),
                "native call failed: Rng range requires min < max",
                "{bounds:?}"
            );
            assert_eq!(
                call(&mut fresh, jit, next_word, ()).unwrap(),
                0x5317_5d61_490b_23df,
                "{bounds:?}"
            );
        }
    });
}
