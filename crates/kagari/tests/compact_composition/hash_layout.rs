//! Run the same observable checks for each HashRow and bucket layout.
use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{Program, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_stdlib::portable;

#[test]
fn hash_layout_preserves_managed_rows_and_filters_probes_by_full_hash() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();

    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let image = build(
            &session,
            "memory:///hash-layout.kgr",
            include_str!("../fixtures/measurements/hash-layout.kgr"),
        );
        let bytes = image.to_bytes(&cancel).unwrap();
        for input in [image.into_parts().0, load(&bytes, &cancel)] {
            let program = engine.link(input, &cancel).unwrap();
            check_release_and_probes(&program, jit);
            check_failed_rebuild(&program, jit);
        }
    }
}

fn check_release_and_probes(program: &Program, jit: bool) {
    let stride = program.bind::<(), ()>("stride").unwrap();
    let erase = program.bind::<(), ()>("erase_six").unwrap();
    let clear = program.bind::<(), ()>("clear").unwrap();
    let singleton = program.bind::<(), ()>("singleton").unwrap();
    let pressure = program.bind::<(u64,), u64>("pressure").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 48 * 1024,
        ..Default::default()
    });
    actor.start_backend_observation();
    actor.call(stride, ()).unwrap();
    // Live payloads plus the probe use 44 KiB. One stale slot would reach
    // 48 KiB before counting any array headers or the table itself.
    for (edit, live) in [(erase, 2), (clear, 0), (singleton, 1)] {
        actor.call(edit, ()).unwrap();
        actor.collect_idle().unwrap();
        let bytes = (44 - 4 * live) * 1024;
        assert_eq!(actor.call(pressure, (bytes,)).unwrap(), live);
    }
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit > 0, jit, "{counts:?}");
    assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
}

fn check_failed_rebuild(program: &Program, jit: bool) {
    let start = program.bind::<(), u64>("start_cursor").unwrap();
    let reserve = program.bind::<(), ()>("reserve").unwrap();
    let intact = program.bind::<(u64,), ()>("check_cursor").unwrap();
    let clear = program.bind::<(), ()>("clear").unwrap();
    // A 2048-bucket rebuild fits alone, but not alongside 32 KiB of values.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 40 * 1024,
        ..Default::default()
    });
    actor.start_backend_observation();
    let capacity = actor.call(start, ()).unwrap();
    let error = actor.call(reserve, ()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.to_string(), "actor managed heap limit exceeded");
    actor.collect_idle().unwrap();
    actor.call(intact, (capacity,)).unwrap();
    actor.call(clear, ()).unwrap();
    actor.collect_idle().unwrap();
    actor.call(reserve, ()).unwrap();
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit > 0, jit, "{counts:?}");
    assert_eq!(counts.interpreted > 0, !jit, "{counts:?}");
}
