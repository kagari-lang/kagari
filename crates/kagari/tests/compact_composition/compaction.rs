//! Removing managed rows can determine whether a later callback fits the live quota.
use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{ExecutionError, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_stdlib::{io, portable};
use std::sync::{Arc, Mutex};

#[test]
fn allocating_callback_after_rejecting_six_large_rows() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();

    let active = Arc::new(Mutex::new(CancellationToken::default()));
    for (engine, jit) in engines(|| {
        let signal = Arc::clone(&active);
        let output = io::bindings(move |text, suffix| {
            assert_eq!((text, suffix), ("cancel compaction", ""));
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
        let artifact = build(
            &session,
            "memory:///compaction-quota.kgr",
            include_str!("../fixtures/measurements/compaction-quota.kgr"),
        );
        let bytes = artifact.to_bytes(&cancel).unwrap();
        for (stripped, input) in [
            (false, artifact.into_parts().0),
            (true, load(&bytes, &cancel)),
        ] {
            let program = engine.link(input, &cancel).unwrap();
            let prepare = program.bind::<(), bool>("prepare").unwrap();
            let compact = program.bind::<(bool, u64), ()>("compact").unwrap();
            let inspect = program.bind::<(bool, bool), bool>("inspect").unwrap();
            let next_id = program.bind::<(), u8>("next_id").unwrap();
            let reuse = program.bind::<(u64,), bool>("reuse").unwrap();
            let sparse = program.bind::<(bool,), bool>("sparse").unwrap();
            for dedup in [false, true] {
                // The 64 KiB payload fits, but even one length-sized u64 table cannot.
                let mut large = program.runtime(RuntimeLimits {
                    max_heap_bytes: 112 * 1024,
                    ..Default::default()
                });
                assert!(large.call(sparse, (dedup,)).unwrap());
                for (limit, request, fault) in [
                    (48, 8, None),
                    (64, 24, None),
                    // All eight 4 KiB payloads remain live during the last callback.
                    (48, 24, Some(RuntimeErrorKind::ResourceLimitExceeded)),
                    (
                        48,
                        0,
                        EXECUTION_CANCELLATION.then_some(RuntimeErrorKind::Cancelled),
                    ),
                ] {
                    let mut actor = program.runtime(RuntimeLimits {
                        max_heap_bytes: limit * 1024,
                        ..Default::default()
                    });
                    assert!(actor.call(prepare, ()).unwrap());
                    actor.collect_idle().unwrap();
                    let token = CancellationToken::default();
                    *active.lock().unwrap() = token.clone();
                    actor.start_backend_observation();
                    let result = actor.call_with_cancel(compact, (dedup, request * 1024), &token);
                    assert_eq!(token.check().is_err(), request == 0);
                    let counts = actor.take_backend_observation().unwrap();
                    assert_eq!(counts.jit > 0, jit);
                    assert_eq!(counts.interpreted > 0, !jit);
                    let case = format!(
                        "jit={jit} stripped={stripped} dedup={dedup} heap={limit}KiB draw={request}KiB"
                    );
                    if let Some(kind) = fault {
                        assert_eq!(result.unwrap_err().kind(), kind, "{case}");
                        actor.collect_idle().unwrap();
                        assert!(actor.call(inspect, (dedup, false)).unwrap(), "{case}");
                        if dedup {
                            // Rejections alone did not move anything. Retain already swapped 0 and 1.
                            assert_eq!(actor.call(next_id, ()).unwrap(), 1);
                        } else {
                            assert_invalidated(actor.call(next_id, ()).unwrap_err());
                        }
                        actor.call(compact, (dedup, 8 * 1024)).unwrap();
                    } else {
                        result.unwrap();
                    }
                    assert!(actor.call(inspect, (dedup, true)).unwrap(), "{case}");
                    assert_invalidated(actor.call(next_id, ()).unwrap_err());
                    actor.collect_idle().unwrap();
                    // Leave just 10 KiB: the two survivors fit, even one stale edge would not.
                    assert!(
                        actor.call(reuse, (((limit - 10) * 1024) as u64,)).unwrap(),
                        "{case}"
                    );
                }
            }
        }
    }
}

fn assert_invalidated(error: ExecutionError) {
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(
        error.to_string(),
        "native call failed: collection changed during iteration"
    );
}
