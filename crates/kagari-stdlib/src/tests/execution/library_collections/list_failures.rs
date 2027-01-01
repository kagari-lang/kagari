//! Collection faults preserve completed edits and release callback scopes.
use super::linked_compact;
use crate::{
    authored_standard, io, portable,
    tests::execution::common::{cold_compact_artifact, compile_compact},
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{ExecutionError, RuntimeLimits, ValueRoot},
    error::RuntimeErrorKind,
};

const SOURCE: &str = concat!(
    include_str!("../../../../tests/fixtures/collections/wrapped-source-failure.kgr"),
    "\n",
    include_str!("../../../../tests/fixtures/native/authored-list-witness.kgr"),
);

const CURSOR_SOURCE: &str =
    include_str!("../../../../tests/fixtures/collections/sort-cursor-read.kgr");

fn assert_vec_fault(error: ExecutionError, message: &str) {
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
    assert_eq!(error.to_string(), format!("native call failed: {message}"));
}

fn assert_invalidated(error: ExecutionError) {
    assert_vec_fault(error, "collection changed during iteration");
}

#[test]
fn vec_nc04a_equality_checks_revisions_only_on_the_next_read() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "vec-equality-reentry.kgr",
        include_str!("../../../../tests/fixtures/collections/vec-equality-reentry.kgr"),
        &cancel,
    );
    let attempt = program.bind::<(i32,), bool>("attempt").unwrap();
    let effects = program
        .bind::<(), ValueRoot<(i32, u64)>>("effects")
        .unwrap();
    for (mode, expected) in [(0, (1426, 0)), (1, (1425, 0)), (2, (1425, 0)), (3, (11, 2))] {
        let mut actor = program.runtime(Default::default());
        let result = actor.call_with_cancel(attempt, (mode,), &cancel);
        match mode {
            // A mismatch returns without reading the edited right vector again.
            0 | 3 => assert!(!result.unwrap()),
            // The last item compared equal, so the final right read checks its revision.
            1 => assert_invalidated(result.unwrap_err()),
            _ => {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{error}");
                assert_eq!(error.to_string(), "integer division by zero");
                assert_eq!(
                    error.location().unwrap().function().declaration.name(),
                    Some("fail_eq")
                );
            }
        }
        let snapshot = actor.call_with_cancel(effects, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&snapshot, Default::default(), &cancel)
                .unwrap(),
            expected,
            "mode {mode}"
        );
    }
}

#[test]
fn vec_nc02_exclusive_edit_rejects_aliases_and_cursor_reads() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "sort-cursor-read.kgr",
        concat!(
            include_str!("../../../../tests/fixtures/collections/sort-cursor-read.kgr"),
            "\n",
            include_str!("../../../../tests/fixtures/collections/sort-guard-nested.kgr"),
            "\n",
            include_str!("../../../../tests/fixtures/collections/sort-guard-push.kgr"),
            "\n",
            include_str!("../../../../tests/fixtures/collections/sort-guard-write.kgr"),
        ),
        &cancel,
    );
    let unchanged = program.bind::<(), bool>("unchanged").unwrap();
    let push = program.bind::<(), bool>("push").unwrap();
    for member in [
        "guard_cursor",
        "guard_nested",
        "guard_push",
        "guard_index_write",
        "guard_index_read",
        "guard_retain_get",
        "guard_retain_set",
    ] {
        let attempt = program.bind::<(), ()>(member).unwrap();
        let mut actor = program.runtime(Default::default());
        let error = actor
            .call_with_cancel(attempt, (), &cancel)
            .expect_err(member);
        assert_vec_fault(error, "collection access conflict");
        assert!(
            actor.call_with_cancel(unchanged, (), &cancel).unwrap(),
            "{member}"
        );
        assert!(
            actor.call_with_cancel(push, (), &cancel).unwrap(),
            "{member}"
        );
    }
}

#[test]
fn vec_nc02_cursor_survives_set_and_reserve_but_not_push() {
    let cancel = CancellationToken::default();
    let program = linked_compact("sort-cursor-read.kgr", CURSOR_SOURCE, &cancel);
    let start = program.bind::<(), ()>("start").unwrap();
    let invalid = program.bind::<(), ()>("invalid_alias_write").unwrap();
    let nonstructural = program.bind::<(), bool>("after_set_and_reserve").unwrap();
    let push = program.bind::<(), bool>("push").unwrap();
    let read = program.bind::<(), ValueRoot<Option<i32>>>("read").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.call_with_cancel(start, (), &cancel).unwrap();
    assert_vec_fault(
        actor.call_with_cancel(invalid, (), &cancel).unwrap_err(),
        "collection index out of bounds",
    );
    assert!(actor.call_with_cancel(nonstructural, (), &cancel).unwrap());
    assert!(actor.call_with_cancel(push, (), &cancel).unwrap());
    assert_invalidated(
        actor
            .call_with_cancel(read, (), &cancel)
            .err()
            .expect("read after push"),
    );
}

#[test]
fn vec_nc02_sort_keeps_reference_multiset_across_traps_and_cancellation_modes() {
    type Contents = (u64, i32, i32, i32, i32);
    type Effects = (i32, i32, i32);

    let cancel = CancellationToken::default();
    let interrupt = CancellationToken::default();
    let stop_sort = interrupt.clone();
    let output = io::bindings(move |text, suffix| {
        assert_eq!((text, suffix), ("cancel sort", ""));
        stop_sort.cancel();
        Ok(())
    });
    let (source, root) = authored_standard::capture(
        "sort-comparator-failure.kgr",
        include_str!("../../../../tests/fixtures/collections/sort-comparator-failure.kgr"),
        true,
    );
    let verified = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let engine = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
    .into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let start = program.bind::<(), ()>("start").unwrap();
    let attempt = program.bind::<(bool,), ()>("attempt").unwrap();
    let contents = program.bind::<(), ValueRoot<Contents>>("contents").unwrap();
    let effects = program.bind::<(), ValueRoot<Effects>>("effects").unwrap();
    let read = program.bind::<(), ()>("read_cursor").unwrap();

    // The third comparison is in a later merge, after descending pairs have
    // already swapped. Allocate past the heap budget inside that comparison.
    for (should_cancel, token) in [(false, &cancel), (true, &interrupt)] {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        actor.call_with_cancel(start, (), &cancel).unwrap();
        let result = actor.call_with_cancel(attempt, (should_cancel,), token);
        if should_cancel {
            assert!(interrupt.check().is_err());
            #[cfg(feature = "cancellation")]
            {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), RuntimeErrorKind::Cancelled, "{error}");
            }
            #[cfg(not(feature = "cancellation"))]
            result.unwrap();
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{error}");
            assert_eq!(error.to_string(), "integer division by zero");
        }
        let snapshot = actor.call_with_cancel(contents, (), &cancel).unwrap();
        let (len, a, b, c, d) = actor
            .decode_value(&snapshot, Default::default(), &cancel)
            .unwrap();
        assert_eq!(len, 4);
        let mut keys = [a, b, c, d];
        assert_ne!(keys, [3, 1, 2, 0], "no committed moves");
        #[cfg(not(feature = "cancellation"))]
        if should_cancel {
            assert_eq!(keys, [0, 1, 2, 3]);
        }
        keys.sort_unstable();
        assert_eq!(keys, [0, 1, 2, 3]);
        let snapshot = actor.call_with_cancel(effects, (), &cancel).unwrap();
        let expected = if should_cancel && !cfg!(feature = "cancellation") {
            (5, 5, 136)
        } else {
            (3, 3, 136)
        };
        assert_eq!(
            actor
                .decode_value(&snapshot, Default::default(), &cancel)
                .unwrap(),
            expected
        );
        assert_invalidated(actor.call_with_cancel(read, (), &cancel).unwrap_err());
    }
}

#[test]
fn vec_nc02_retain_and_dedup_keep_completed_removals_on_trap() {
    type Retained = (i32, u64, i32, i32, i32);
    type Deduped = (i32, u64, i32, i32, i32, i32);

    let cancel = CancellationToken::default();
    let program = linked_compact(
        "retain-callback-failure.kgr",
        include_str!("../../../../tests/fixtures/collections/retain-callback-failure.kgr"),
        &cancel,
    );
    let retained = program.bind::<(), ValueRoot<Retained>>("retained").unwrap();
    let deduped = program.bind::<(), ValueRoot<Deduped>>("deduped").unwrap();
    let mut actor = program.runtime(Default::default());

    let retain = program.bind::<(), ()>("retain_attempt").unwrap();
    let error = actor.call_with_cancel(retain, (), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{error}");
    assert_eq!(error.to_string(), "integer division by zero");
    let snapshot = actor.call_with_cancel(retained, (), &cancel).unwrap();
    let (calls, len, kept, a, b) = actor
        .decode_value(&snapshot, Default::default(), &cancel)
        .unwrap();
    assert_eq!((calls, len, kept), (3, 3, 2));
    let mut unvisited = [a, b];
    unvisited.sort_unstable();
    assert_eq!(unvisited, [3, 4]);

    let dedup = program.bind::<(), ()>("dedup_attempt").unwrap();
    let error = actor.call_with_cancel(dedup, (), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{error}");
    assert_eq!(error.to_string(), "integer division by zero");
    let snapshot = actor.call_with_cancel(deduped, (), &cancel).unwrap();
    let (calls, len, first, second, a, b) = actor
        .decode_value(&snapshot, Default::default(), &cancel)
        .unwrap();
    assert_eq!((calls, len, first, second), (3, 4, 10, 20));
    let mut unvisited = [a, b];
    unvisited.sort_unstable();
    assert_eq!(unvisited, [21, 30]);
}

#[test]
fn aliased_list_edits_commit_before_wrapped_invalidation_and_allow_cutoff() {
    type State = (i32, i32, i32, i32, i32, i32);

    let cancel = CancellationToken::default();
    let program = linked_compact("wrapped-source-failure.kgr", SOURCE, &cancel);
    let attempt = program.bind::<(), ()>("attempt").unwrap();
    let committed = program.bind::<(), ValueRoot<State>>("committed").unwrap();
    let cutoff = program.bind::<(), bool>("cutoff").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });

    for _ in 0..128 {
        let error = actor.call_with_cancel(attempt, (), &cancel).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        assert_eq!(
            error.location().unwrap().function().declaration.name(),
            Some("structurally_modified_iterator")
        );
        let snapshot = actor.call_with_cancel(committed, (), &cancel).unwrap();
        let snapshot = actor
            .decode_value(&snapshot, Default::default(), &cancel)
            .unwrap();
        // On the failed pair, zip consumes the second left item before the
        // right cursor checks its generation. The right predicate and loop
        // body never see a second item. The first structural write survives.
        assert_eq!(snapshot, (2, 1, 1, 1, 2, 0));
        // A take cursor that reached its limit stops before observing another
        // mutation. A fresh cursor can still read the fully edited list.
        assert!(actor.call_with_cancel(cutoff, (), &cancel).unwrap());
    }
}
