use super::linked_compact;
use crate::{
    authored_standard, io, portable,
    tests::execution::common::{cold_compact_artifact, compile_compact},
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{DtoRoot, Limits, StringRoot},
    error::RuntimeErrorKind,
};

#[test]
fn nc04b_debug_reads_live_lanes_but_keeps_both_fields_of_the_current_row() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "debug-live.kgr",
        include_str!("../../../../tests/fixtures/collections/debug-live.kgr"),
        &cancel,
    );
    let nested = program.bind::<(), StringRoot>("nested").unwrap();
    let mut actor = program.runtime(Limits::default());
    let result = actor.call(nested, (), &cancel).unwrap();
    assert_eq!(actor.string(&result).unwrap(), "[[\"中\\n\"], []]");

    let map = program.bind::<(i32,), StringRoot>("map").unwrap();
    let vec = program.bind::<(i32,), StringRoot>("vec").unwrap();
    let effects = program
        .bind::<(), DtoRoot<(i32, i32, u64, u64)>>("effects")
        .unwrap();

    for (entry, collection, mode, rendered, expected) in [
        (
            map,
            "HashMap",
            1,
            Some("HashMap(key:5: value:6, key:1: value:3, key:2: value:7)"),
            (561327, 528, 3, 0),
        ),
        (map, "HashMap", 2, None, (5613, 528, 0, 0)),
        (vec, "Vec", 1, Some("[1, 3]"), (13, 0, 0, 2)),
        (vec, "Vec", 2, None, (13, 0, 0, 3)),
    ] {
        let mut actor = program.runtime(Limits {
            max_heap_bytes: 8192,
            ..Limits::default()
        });
        let result = actor.call(entry, (mode,), &cancel);
        if let Some(text) = rendered {
            assert_eq!(actor.string(&result.unwrap()).unwrap(), text);
        } else {
            let Err(error) = result else {
                panic!("{collection} read after structural mutation succeeded");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            assert_eq!(
                error.to_string(),
                format!(
                    "native call failed: {collection} iterator invalidated by structural mutation"
                )
            );
        }
        let snapshot = actor.call(effects, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&snapshot, Default::default(), &cancel)
                .unwrap(),
            expected
        );
    }
}

#[test]
fn nc04b_debug_large_output_and_failure_cleanup() {
    let cancel = CancellationToken::default();
    let interrupt = CancellationToken::default();
    let stop = interrupt.clone();
    let output = io::bindings(move |text, suffix| {
        assert_eq!((text, suffix), ("cancel debug", ""));
        stop.cancel();
        Ok(())
    });
    let (source, root) = authored_standard::capture(
        "debug-limits.kgr",
        include_str!("../../../../tests/fixtures/collections/debug-limits.kgr"),
        true,
    );
    let verified = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let program = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
    .into_engine()
    .link(verified, &cancel)
    .unwrap();
    let render = program
        .bind::<(u64, i32, StringRoot), StringRoot>("render")
        .unwrap();
    let calls = program.bind::<(), i32>("calls").unwrap();
    let expected = |count, text: &str| format!("[{}]", vec![text; count].join(", "));

    let mut actor = program.runtime(Limits::default());
    // A three-byte codepoint straddles the builder's copy chunk boundary.
    let large = "中".repeat(1500);
    let text = actor.root_string(&large, &cancel).unwrap();
    let result = actor.call(render, (512, 0, &text), &cancel).unwrap();
    assert_eq!(actor.string(&result).unwrap(), expected(512, &large));
    assert_eq!(actor.call(calls, (), &cancel).unwrap(), 512);
    drop(result);
    let result = actor.call(render, (512, 47, &text), &interrupt);
    assert!(interrupt.check().is_err());
    #[cfg(feature = "cancellation")]
    {
        let err = result.err().expect("cancelled Debug succeeded");
        assert_eq!(err.kind(), RuntimeErrorKind::Cancelled);
        assert_eq!(actor.call(calls, (), &cancel).unwrap(), 47);
    }
    #[cfg(not(feature = "cancellation"))]
    {
        assert_eq!(
            actor.string(&result.unwrap()).unwrap(),
            expected(512, &large)
        );
        assert_eq!(actor.call(calls, (), &cancel).unwrap(), 512);
    }
    let result = actor.call(render, (2, 0, &text), &cancel).unwrap();
    assert_eq!(actor.string(&result).unwrap(), expected(2, &large));

    let mut limited = program.runtime(Limits {
        max_heap_bytes: 40 * 1024,
        ..Limits::default()
    });
    let short = "0123456789abcdef中0123456789abcdef";
    let text = limited.root_string(short, &cancel).unwrap();
    // The input and a small prefix fit; growing the rendered bytes does not.
    // Retry to expose leaked capacity, then render on the same actor successfully.
    let mut previous = None;
    for _ in 0..3 {
        let Err(err) = limited.call(render, (1024, 0, &text), &cancel) else {
            panic!("Debug exceeded the quota without trapping");
        };
        assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let completed = limited.call(calls, (), &cancel).unwrap();
        assert!((1..1024).contains(&completed));
        assert_eq!(completed, *previous.get_or_insert(completed));
    }
    let result = limited.call(render, (4, 0, &text), &cancel).unwrap();
    assert_eq!(limited.string(&result).unwrap(), expected(4, short));
}
