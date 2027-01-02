use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{DriveStatus, Program, RuntimeLimits},
    error::RuntimeErrorKind::{Cancelled, HostCallFailure, ResourceLimitExceeded, ScriptPanic},
};
use kagari_stdlib::portable;

fn exercise(source: &str, verify: impl Fn(&Program, bool)) {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let image = build(&session, "memory:///tree.kgr", source);
        let bytes = image.to_bytes(&cancel).unwrap();
        for input in [image.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            verify(&program, jit);
        }
    }
}

const FAILURES: &str = include_str!("../fixtures/measurements/s3-tree-failures.kgr");
const INVALIDATED: &str = "native call failed: collection changed during iteration";

#[test]
fn tree_guards_and_unpublished_paths_survive_interruption() {
    exercise(FAILURES, |program, jit| {
        let mut actor = program.runtime(Default::default());
        let prepare = program.bind::<(bool,), ()>("prepare").unwrap();
        let attempt = program.bind::<(i32,), ()>("attempt").unwrap();
        let verify = program.bind::<(bool, bool, i32), ()>("verify").unwrap();
        let invalidate = program.bind::<(i32,), ()>("invalidate").unwrap();
        let stale = program.bind::<(), ()>("stale").unwrap();
        actor.start_backend_observation();
        for mode in 1..=4 {
            let merge = mode == 2;
            actor.call(prepare, (merge,)).unwrap();
            let error = actor.call(attempt, (mode,)).unwrap_err();
            let (kind, message) = if mode == 1 || mode == 4 {
                (ScriptPanic, "script panic: tree comparison")
            } else {
                (
                    HostCallFailure,
                    "native call failed: collection access conflict",
                )
            };
            assert_eq!(error.kind(), kind);
            assert_eq!(error.to_string(), message);
            actor.collect_idle().unwrap();
            actor
                .call(verify, (merge, false, if mode == 3 { 2 } else { 1 }))
                .unwrap();
            let error = actor.call(stale, ()).unwrap_err();
            assert_eq!(error.kind(), HostCallFailure);
            assert_eq!(error.to_string(), INVALIDATED);
            if mode <= 3 {
                let error = actor.call(invalidate, (mode - 1,)).unwrap_err();
                assert_eq!(error.kind(), HostCallFailure);
                assert_eq!(error.to_string(), INVALIDATED);
            }
        }
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(counts.jit > 0, jit, "{counts:?}");
        assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");

        let interrupt = program.bind_async::<(bool,), ()>("interrupt").unwrap();
        // Interrupt the second half of a split or the packing of joined siblings.
        for (merge, name, stop) in [(false, "slice", 2), (true, "split", 1)] {
            actor.call(prepare, (merge,)).unwrap();
            let task = actor.submit(interrupt, (merge,)).unwrap();
            let mut visits = 0;
            let status = actor
                .drive_observed(&mut |point| {
                    let site = point.site(0).unwrap();
                    if site.pc == 0 && site.function.declaration.name() == Some(name) {
                        visits += 1;
                        if visits == stop {
                            task.cancel();
                        }
                    }
                })
                .unwrap();
            assert_eq!(visits, stop, "{name}");
            assert_eq!(status, DriveStatus::Idle);
            assert_eq!(
                task.outcome().unwrap().result().unwrap_err().kind(),
                Cancelled
            );
            actor.collect_idle().unwrap();
            if !EXECUTION_CANCELLATION {
                assert_eq!(actor.call(stale, ()).unwrap_err().to_string(), INVALIDATED);
            }
            actor
                .call(verify, (merge, !EXECUTION_CANCELLATION, 0))
                .unwrap();
        }
    });
}

#[test]
fn tree_drafts_charge_heap_and_removed_payloads_are_collectible() {
    exercise(FAILURES, |program, _| {
        let prepare = program.bind::<(bool,), ()>("prepare").unwrap();
        let reserve = program.bind::<(u64,), ()>("reserve_heap").unwrap();
        let edit = program.bind::<(bool,), ()>("edit").unwrap();
        let verify = program.bind::<(bool, bool, i32), ()>("verify").unwrap();
        let limits = || RuntimeLimits {
            max_heap_bytes: 48 * 1024,
            ..Default::default()
        };
        // Leave enough space to build a draft, but not to finish the split
        // or coalescing copy. A retry must still encounter the same edit.
        for (merge, site) in [(false, "slice"), (true, "combine")] {
            let mut actor = program.runtime(limits());
            actor.call(prepare, (merge,)).unwrap();
            actor.call(reserve, (48 * 1024 - 3840,)).unwrap();
            for _ in 0..2 {
                actor.collect_idle().unwrap();
                let error = actor.call(edit, (merge,)).unwrap_err();
                assert_eq!(error.kind(), ResourceLimitExceeded);
                assert_eq!(
                    error.location().unwrap().function().declaration.name(),
                    Some(site)
                );
            }
            actor.call(reserve, (0,)).unwrap();
            actor.collect_idle().unwrap();
            actor.call(verify, (merge, false, 0)).unwrap();
        }
        let release = program.bind::<(bool,), ()>("release").unwrap();
        let pressure = program.bind::<(u64, u64), ()>("pressure").unwrap();
        let mut actor = program.runtime(limits());
        for (clear, live) in [(false, 2), (true, 0)] {
            actor.call(release, (clear,)).unwrap();
            actor.collect_idle().unwrap();
            actor
                .call(pressure, ((47 - 2 * live) * 1024, live))
                .unwrap();
        }
    });
}

#[test]
fn tree_ranges_and_edits_match_a_direct_address_model() {
    exercise(
        include_str!("../fixtures/measurements/s3-btree.kgr"),
        |program, jit| {
            let check = program.bind::<(), ()>("check").unwrap();
            let mut actor = program.runtime(Default::default());
            actor.start_backend_observation();
            actor.call(check, ()).unwrap();
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit, "{counts:?}");
            assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
        },
    );
}
