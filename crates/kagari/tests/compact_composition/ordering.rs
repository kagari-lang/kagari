//! Vec::sort must preserve shared objects across both completed and interrupted edits.
use super::stripped::{engines, load};
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{ArrayRoot, Program, Runtime},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::{io, portable};
use std::{
    cmp::Reverse,
    sync::{Arc, Mutex},
};

#[test]
fn vec_sort_preserves_stable_tags_and_releases_the_guard_on_every_exit() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///vec-ordering.kgr",
            include_str!("../fixtures/measurements/vec-ordering.kgr"),
        ))
        .unwrap();
    let active = Arc::new(Mutex::new(CancellationToken::default()));
    for (engine, jit) in engines(|| {
        let signal = Arc::clone(&active);
        let output = io::bindings(move |text, suffix| {
            assert_eq!((text, suffix), ("cancel cmp", ""));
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
        let artifact = export(&checked, Default::default()).unwrap();
        let bytes = artifact.to_bytes(&cancel).unwrap();
        for input in [artifact.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            for keyed in [false, true] {
                exercise(&program, jit, &active, keyed);
            }
        }
    }
}

fn stable_order(tags: &[u64]) -> Vec<u64> {
    let mut expected = tags.to_vec();
    expected.sort_by_key(|tag| Reverse(tag % 4));
    expected
}

fn exercise(program: &Program, jit: bool, active: &Mutex<CancellationToken>, keyed: bool) {
    let start = program.bind::<(u64, bool), ()>("start").unwrap();
    let order = program.bind::<(), ()>("order").unwrap();
    let cursor = program.bind::<(), bool>("cursor").unwrap();
    let tags = program.bind::<(), ArrayRoot<u64>>("tags").unwrap();
    let snapshot = |actor: &mut Runtime| {
        let root = actor.call(tags, ()).unwrap();
        actor.borrow(&root).unwrap().to_vec()
    };
    let mut actor = program.runtime(Default::default());
    for (name, sizes) in [
        ("order", &[0, 1, 2, 8, 15, 16, 17, 257][..]),
        ("read_alias", &[16, 17]),
        ("trap", &[16, 17]),
        ("cancel", &[16, 17]),
    ] {
        let attempt = program.bind::<(), ()>(name).unwrap();
        for &n in sizes {
            actor.call(start, (n, keyed)).unwrap();
            let running = CancellationToken::default();
            *active.lock().unwrap() = running.clone();
            actor.start_backend_observation();
            let result = actor.call_with_cancel(attempt, (), &running);
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit, "{name} n={n}: {counts:?}");
            assert_eq!(counts.interpreted > 0, !jit, "{name} n={n}: {counts:?}");
            assert_eq!(running.check().is_err(), name == "cancel");

            let completed = result.is_ok();
            match name {
                "read_alias" => {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
                    assert_eq!(
                        error.to_string(),
                        "native call failed: collection access conflict"
                    );
                }
                "trap" => {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
                    assert_eq!(error.to_string(), "integer division by zero");
                }
                "cancel" if EXECUTION_CANCELLATION => {
                    assert_eq!(result.unwrap_err().kind(), RuntimeErrorKind::Cancelled);
                }
                _ => result.unwrap(),
            }

            let original: Vec<_> = (0..n).collect();
            let actual = snapshot(&mut actor);
            if completed {
                assert_eq!(actual, stable_order(&original), "{name} n={n}");
            } else if name == "read_alias" {
                assert_eq!(actual, original);
            } else {
                let mut multiset = actual.clone();
                multiset.sort_unstable();
                assert_eq!(multiset, original, "{name} n={n}");
            }

            // A failure may precede or follow a committed reorder. Check the old
            // cursor before retrying, without prescribing a comparison schedule.
            if actual == original {
                assert!(actor.call(cursor, ()).unwrap());
            } else {
                let error = actor.call(cursor, ()).unwrap_err();
                assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
                assert_eq!(
                    error.to_string(),
                    "native call failed: collection changed during iteration"
                );
            }
            if !completed {
                actor.call(order, ()).unwrap();
                assert_eq!(snapshot(&mut actor), stable_order(&actual), "{name} n={n}");
            }
        }
    }
}
