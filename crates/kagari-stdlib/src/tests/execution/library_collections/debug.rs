use super::linked_compact;
use crate::{
    authored_standard, io, portable,
    tests::execution::common::{cold_compact_artifact, compile_compact},
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{RuntimeLimits, StringRoot, ValueRoot},
    error::RuntimeErrorKind,
};

#[test]
fn nc04b_debug_reads_live_entries_but_keeps_both_fields_of_the_current_row() {
    type Trace = (i32, i32, i32, i32, i32, i32);
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "debug-live.kgr",
        include_str!("../../../../tests/fixtures/collections/debug-live.kgr"),
        &cancel,
    );
    let nested = program.bind::<(), StringRoot>("nested").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let result = actor.call_with_cancel(nested, (), &cancel).unwrap();
    assert_eq!(actor.borrow(&result).unwrap(), "[[\"中\\n\"], []]");

    let map = program.bind::<(i32, bool), StringRoot>("map").unwrap();
    let vec = program.bind::<(i32, bool), StringRoot>("vec").unwrap();
    let effects = program
        .bind::<(), ValueRoot<(Trace, i32, u64, u64)>>("effects")
        .unwrap();

    for (entry, is_map, mode, view) in [
        (map, true, 1, false),
        (map, true, 2, false),
        (vec, false, 1, false),
        (vec, false, 2, false),
        // The interface cursor captures a pair before key formatting and
        // checks for invalidation even after formatting the last list item.
        (map, true, 1, true),
        (vec, false, 2, true),
    ] {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..RuntimeLimits::default()
        });
        let result = actor.call_with_cancel(entry, (mode, view), &cancel);
        let snapshot = actor.call_with_cancel(effects, (), &cancel).unwrap();
        let (trace, work, rows, items) = actor
            .decode_value(&snapshot, Default::default(), &cancel)
            .unwrap();
        let expected = if is_map {
            let (a, av, b, bv, c, cv) = trace;
            assert!((1..=3).contains(&a) && (1..=3).contains(&b) && a != b);
            // Both values must predate the edit made while formatting the second key.
            assert_eq!((av, bv), (a + 3, b + 3));
            assert_eq!((work, items), (528, 0));
            if mode == 1 {
                let mut keys = [a, b, c];
                keys.sort_unstable();
                assert_eq!(keys, [1, 2, 3]);
                assert_eq!((cv, rows), (c + 6, 3));
                let name = if view { "Map" } else { "HashMap" };
                Some(format!(
                    "{name}(key:{a}: value:{av}, key:{b}: value:{bv}, key:{c}: value:{cv})"
                ))
            } else {
                assert_eq!((c, cv, rows), (0, 0, 0));
                None
            }
        } else {
            assert_eq!(trace, (1, 3, 0, 0, 0, 0));
            assert_eq!((work, rows, items), (0, 0, if mode == 1 { 2 } else { 3 }));
            (mode == 1).then(|| "[1, 3]".to_owned())
        };
        if let Some(text) = expected {
            assert_eq!(actor.borrow(&result.unwrap()).unwrap(), text);
        } else {
            let Err(error) = result else {
                panic!("read after structural mutation succeeded");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            assert_eq!(
                error.to_string(),
                "native call failed: collection changed during iteration"
            );
        }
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

    let mut actor = program.runtime(RuntimeLimits::default());
    // A three-byte codepoint straddles the builder's copy chunk boundary.
    let large = "中".repeat(1500);
    let text = actor.root_string_with_cancel(&large, &cancel).unwrap();
    let result = actor
        .call_with_cancel(render, (512, 0, &text), &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&result).unwrap(), expected(512, &large));
    assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 512);
    drop(result);
    let result = actor.call_with_cancel(render, (512, 47, &text), &interrupt);
    assert!(interrupt.check().is_err());
    #[cfg(feature = "cancellation")]
    {
        let err = result.err().expect("cancelled Debug succeeded");
        assert_eq!(err.kind(), RuntimeErrorKind::Cancelled);
        assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 47);
    }
    #[cfg(not(feature = "cancellation"))]
    {
        assert_eq!(
            actor.borrow(&result.unwrap()).unwrap(),
            expected(512, &large)
        );
        assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 512);
    }
    let result = actor
        .call_with_cancel(render, (2, 0, &text), &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&result).unwrap(), expected(2, &large));

    let mut limited = program.runtime(RuntimeLimits {
        max_heap_bytes: 40 * 1024,
        ..RuntimeLimits::default()
    });
    let short = "0123456789abcdef中0123456789abcdef";
    let text = limited.root_string_with_cancel(short, &cancel).unwrap();
    // The input and a small prefix fit; growing the rendered bytes does not.
    // Retry to expose leaked capacity, then render on the same actor successfully.
    let mut previous = None;
    for _ in 0..3 {
        let Err(err) = limited.call_with_cancel(render, (1024, 0, &text), &cancel) else {
            panic!("Debug exceeded the quota without trapping");
        };
        assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let completed = limited.call_with_cancel(calls, (), &cancel).unwrap();
        assert!((1..1024).contains(&completed));
        assert_eq!(completed, *previous.get_or_insert(completed));
    }
    let result = limited
        .call_with_cancel(render, (4, 0, &text), &cancel)
        .unwrap();
    assert_eq!(limited.borrow(&result).unwrap(), expected(4, short));
}
