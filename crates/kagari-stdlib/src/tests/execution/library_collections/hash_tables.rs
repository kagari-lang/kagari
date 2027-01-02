use super::{edited_compact, linked_compact, verified_compact};
use crate::{authored_standard, portable, tests::execution::common::compile_compact};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{ExecutionError, Runtime, RuntimeLimits, TypedFunc, ValueRoot},
    error::RuntimeErrorKind,
};
use kagari_sema::{db::SemanticDb, program::ProgramCheckError};
use kagari_source::diagnostic::DiagnosticKind;

#[test]
fn hash_nc03_protocols_run_from_source_and_stripped_artifact() {
    const NAME: &str = "hash-protocols.kgr";
    const SOURCE: &str = include_str!("../../../../tests/fixtures/collections/hash-protocols.kgr");
    let cancel = CancellationToken::default();
    let (input, root) = authored_standard::capture(NAME, SOURCE, false);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    for (route, product) in [
        ("source", compile_compact(input, root, true, &cancel)),
        ("artifact", verified_compact(NAME, SOURCE, &cancel)),
    ] {
        let program = engine.link(product, &cancel).unwrap();
        let value = program
            .runtime(Default::default())
            .run_entry_with_cancel(&cancel)
            .unwrap();
        assert_eq!(
            value.scalar::<i32>(),
            Some(42),
            "{route}: 1 = map, 2 = set, 3 = entry snapshot"
        );
    }
}

const ENTRY_NAME: &str = "map-entry-cursor.kgr";
const ENTRY_SOURCE: &str =
    include_str!("../../../../tests/fixtures/collections/map-entry-cursor.kgr");

type Entry = Option<(i32, String)>;

fn assert_entries(
    actor: &mut Runtime,
    read: TypedFunc<(), ValueRoot<Entry>>,
    cancel: &CancellationToken,
) {
    let mut next = || {
        let item = actor.call_with_cancel(read, (), cancel).unwrap();
        actor
            .decode_value(&item, Default::default(), cancel)
            .unwrap()
    };
    let mut entries = [next().unwrap(), next().unwrap()];
    entries.sort_unstable_by_key(|(key, _)| *key);
    assert_eq!(entries, [(-7, "current".into()), (19, "second".into())]);
    assert_eq!(next(), None);
    assert_eq!(next(), None);
}

#[test]
fn hash_nc04b_cursor_returns_exact_mixed_pairs_from_source_and_stripped_bytecode() {
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture(ENTRY_NAME, ENTRY_SOURCE, false);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    for product in [
        compile_compact(source, root, true, &cancel),
        verified_compact(ENTRY_NAME, ENTRY_SOURCE, &cancel),
    ] {
        let program = engine.link(product, &cancel).unwrap();
        let start = program.bind::<(), ()>("start").unwrap();
        let read = program.bind::<(), ValueRoot<Entry>>("read").unwrap();
        let ref_key = program
            .bind::<(), ValueRoot<Option<(String, u8)>>>("ref_key")
            .unwrap();
        let mut actor = program.runtime(Default::default());
        actor.call_with_cancel(start, (), &cancel).unwrap();
        assert_entries(&mut actor, read, &cancel);
        let item = actor.call_with_cancel(ref_key, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&item, Default::default(), &cancel)
                .unwrap(),
            Some(("key".into(), 231u8))
        );
    }
}

#[test]
fn hash_nc04b_cursor_commits_after_construction_before_host_materialization() {
    type Wide = (i32, (u64, String));

    let cancel = CancellationToken::default();
    let program = linked_compact(ENTRY_NAME, ENTRY_SOURCE, &cancel);
    let ballast = "x".repeat(4096);
    let quota_error = |error: ExecutionError| {
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(error.to_string(), "actor managed heap limit exceeded");
    };
    // Calibrate each shape on a fresh actor with exactly the same live map.
    let pair_limit =
        |start: TypedFunc<(), ()>, pair: &dyn Fn(&mut Runtime) -> Result<(), ExecutionError>| {
            let with_ballast = |bytes| {
                let mut actor = program.runtime(RuntimeLimits {
                    max_heap_bytes: bytes,
                    ..RuntimeLimits::default()
                });
                actor.call_with_cancel(start, (), &cancel).unwrap();
                let root = actor.root_string_with_cancel(&ballast, &cancel);
                (actor, root)
            };
            let pair_fits = |bytes| {
                let (mut actor, root) = with_ballast(bytes);
                match root.and_then(|_keep| pair(&mut actor)) {
                    Ok(()) => true,
                    Err(error) => {
                        quota_error(error);
                        false
                    }
                }
            };
            let (mut low, mut high) = (4096, 8192);
            assert!(!pair_fits(low) && pair_fits(high));
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                if pair_fits(middle) {
                    high = middle;
                } else {
                    low = middle;
                }
            }
            let (actor, keep) = with_ballast(high);
            (actor, keep.unwrap())
        };

    // The pair fits. Its four-word Option requires managed construction
    // inside next, before the cursor advances. Retry must return that row.
    let wide = program.bind::<(), ValueRoot<Wide>>("wide_pair").unwrap();
    let read = program
        .bind::<(), ValueRoot<Option<Wide>>>("read_wide")
        .unwrap();
    let expected = (-7, (99, "current".to_owned()));
    let (mut actor, keep) = pair_limit(program.bind("start_wide").unwrap(), &|actor| {
        let pair = actor.call_with_cancel(wide, (), &cancel)?;
        assert_eq!(
            actor
                .decode_value(&pair, Default::default(), &cancel)
                .unwrap(),
            expected
        );
        Ok(())
    });
    let Err(error) = actor.call_with_cancel(read, (), &cancel) else {
        panic!("managed Some must exceed quota");
    };
    quota_error(error);
    drop(keep);
    for expected in [Some(expected), None] {
        let item = actor.call_with_cancel(read, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&item, Default::default(), &cancel)
                .unwrap(),
            expected
        );
    }

    // The smaller Option completes entirely in the VM frame. Only the
    // subsequent record handoff fails. Exactly one of two entries remains.
    let pair = program
        .bind::<(), ValueRoot<(i32, String)>>("plain_pair")
        .unwrap();
    let read = program.bind::<(), ValueRoot<Entry>>("read").unwrap();
    let (mut actor, keep) = pair_limit(program.bind("start").unwrap(), &|actor| {
        let pair = actor.call_with_cancel(pair, (), &cancel)?;
        assert_eq!(
            actor
                .decode_value(&pair, Default::default(), &cancel)
                .unwrap(),
            (-7, "current".into())
        );
        Ok(())
    });
    let Err(error) = actor.call_with_cancel(read, (), &cancel) else {
        panic!("materialized Some must exceed quota");
    };
    quota_error(error);
    drop(keep);
    let mut next = || {
        let item = actor.call_with_cancel(read, (), &cancel).unwrap();
        actor
            .decode_value(&item, Default::default(), &cancel)
            .unwrap()
    };
    let (key, value) = next().unwrap();
    assert!(matches!(
        (key, value.as_str()),
        (-7, "current") | (19, "second")
    ));
    assert_eq!(next(), None);
}

#[test]
fn hash_nc03_readonly_interfaces_and_key_bounds_are_checked() {
    const SOURCE: &str = include_str!("../../../../tests/fixtures/collections/hash-readonly.kgr");
    let cancel = CancellationToken::default();
    let (input, root) = authored_standard::capture("hash-readonly.kgr", SOURCE, false);
    let snapshot = SemanticDb::default().snapshot(input, &cancel).unwrap();
    let error = snapshot.check_program(root, &cancel).unwrap_err();
    let ProgramCheckError::Diagnostics(errors) = error else {
        panic!("expected mutator diagnostics, got {error:?}");
    };
    assert_eq!(errors.len(), 4, "{errors:?}");
    for bound in ["Eq", "Hash"] {
        assert!(
            errors.iter().any(|error| error.file == root
                && matches!(&error.diagnostic.kind,
                    DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name }
                    if type_name == "f64" && trait_name == bound
                )),
            "expected f64 key to lack {bound}: {errors:?}"
        );
    }
    for member in ["insert", "remove"] {
        let call = SOURCE.find(&format!("read.{member}(")).unwrap();
        assert!(
            errors.iter().any(|error| error.file == root
                && matches!(&error.diagnostic.kind, DiagnosticKind::UnknownName { name } if name == member)
                && error.diagnostic.span.is_some_and(|span| {
                    span.start >= call && span.start <= call + "read.".len()
                })),
            "expected inaccessible {member}: {errors:?}"
        );
    }
}

#[test]
fn hash_nc03_collisions_preserve_entries_and_original_keys_across_edits_and_growth() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-collision-order.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-collision-order.kgr"),
        &cancel,
    );
    let value = program
        .runtime(Default::default())
        .run_entry_with_cancel(&cancel)
        .unwrap();
    assert_eq!(
        value.scalar::<i32>(),
        Some(42),
        "1 = initial entries, 2 = remove, 3 = insert after remove, 4 = hits after growth, \
         5 = miss after growth, 6 = overwrite/alias probe, 7–9 = retained entries, \
         10 = set no-op, 11 = empty reuse"
    );
}

#[test]
fn hash_nc03_failed_probes_keep_the_entry_and_cursor_and_release_the_guard() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-probe-guards.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-probe-guards.kgr"),
        &cancel,
    );
    let start = program.bind::<(), ()>("start").unwrap();
    let attempt = program.bind::<(bool,), ()>("attempt").unwrap();
    let effects = program
        .bind::<(), ValueRoot<(bool, bool)>>("effects")
        .unwrap();
    let original = program.bind::<(), bool>("original_value_is_live").unwrap();
    let overwrite = program
        .bind::<(), ValueRoot<Option<i32>>>("overwrite_and_read")
        .unwrap();

    for guarded_write in [true, false] {
        let mut actor = program.runtime(Default::default());
        actor.call_with_cancel(start, (), &cancel).unwrap();
        let error = actor
            .call_with_cancel(attempt, (guarded_write,), &cancel)
            .unwrap_err();
        if guarded_write {
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
            assert_eq!(
                error.to_string(),
                "native call failed: collection access conflict"
            );
        } else {
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{error}");
            assert_eq!(error.to_string(), "integer division by zero");
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some("fail_eq")
            );
        }
        let snapshot = actor.call_with_cancel(effects, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&snapshot, Default::default(), &cancel)
                .unwrap(),
            (true, guarded_write)
        );
        assert!(actor.call_with_cancel(original, (), &cancel).unwrap());
        let value = actor.call_with_cancel(overwrite, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_value(&value, Default::default(), &cancel)
                .unwrap(),
            Some(42)
        );
    }
}

fn assert_invalidated_cursor(error: ExecutionError, operation: &str) {
    assert_eq!(
        error.kind(),
        RuntimeErrorKind::HostCallFailure,
        "{operation}: {error}"
    );
    assert_eq!(
        error.to_string(),
        "native call failed: collection changed during iteration",
        "{operation}"
    );
}

#[test]
fn hash_nc04a_equality_keeps_the_left_row_across_the_right_probe() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-equality-reentry.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-equality-reentry.kgr"),
        &cancel,
    );
    let attempt = program.bind::<(i32,), bool>("attempt").unwrap();
    let effects = program
        .bind::<(), ValueRoot<(bool, i32, u64, u64)>>("effects")
        .unwrap();
    for (mode, expected) in [
        (1, (true, 0, 1, 0)),
        (2, (true, 528, 0, 0)),
        (3, (true, 528, 0, 0)),
    ] {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        let result = actor.call_with_cancel(attempt, (mode,), &cancel);
        match mode {
            // Value equality cleared the right table after the probe released it.
            1 => assert!(result.unwrap()),
            // Key equality cleared the left table, but the saved value still compares unequal.
            2 => assert!(!result.unwrap()),
            _ => assert_invalidated_cursor(result.unwrap_err(), "comparison"),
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
fn hash_nc03_committed_structural_edits_invalidate_only_live_cursors() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-cursor-edits.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-cursor-edits.kgr"),
        &cancel,
    );
    let edit_map = program.bind::<(i32, bool), bool>("edit_map").unwrap();
    let read_map = program.bind::<(), bool>("read_map_cursor").unwrap();
    for (edit, operation) in [
        (0, "map insert"),
        (1, "map remove"),
        (2, "map clear"),
        (3, "map reinsert after clear"),
        (4, "map clear when empty"),
    ] {
        let mut actor = program.runtime(Default::default());
        assert!(
            actor
                .call_with_cancel(edit_map, (edit, false), &cancel)
                .unwrap(),
            "{operation}"
        );
        assert_invalidated_cursor(
            actor.call_with_cancel(read_map, (), &cancel).unwrap_err(),
            operation,
        );
        if edit >= 3 {
            assert!(
                actor
                    .call_with_cancel(edit_map, (edit, true), &cancel)
                    .unwrap()
            );
            assert!(actor.call_with_cancel(read_map, (), &cancel).unwrap());
        }
    }

    let remove_set = program.bind::<(), bool>("remove_set").unwrap();
    let read_set = program.bind::<(), bool>("read_set_cursor").unwrap();
    let mut actor = program.runtime(Default::default());
    assert!(actor.call_with_cancel(remove_set, (), &cancel).unwrap());
    assert_invalidated_cursor(
        actor.call_with_cancel(read_set, (), &cancel).unwrap_err(),
        "set remove",
    );
    let reuse_set = program.bind::<(bool, bool), bool>("reuse_set").unwrap();
    for (insert, operation) in [
        (true, "set reinsert after erase"),
        (false, "set clear when empty"),
    ] {
        let mut actor = program.runtime(Default::default());
        assert!(
            actor
                .call_with_cancel(reuse_set, (insert, false), &cancel)
                .unwrap()
        );
        assert_invalidated_cursor(
            actor.call_with_cancel(read_set, (), &cancel).unwrap_err(),
            operation,
        );
        assert!(
            actor
                .call_with_cancel(reuse_set, (insert, true), &cancel)
                .unwrap()
        );
        assert!(actor.call_with_cancel(read_set, (), &cancel).unwrap());
    }
}

#[test]
fn hash_nc03_growth_quota_preserves_entries_and_the_old_cursor() {
    const SOURCE: &str =
        include_str!("../../../../tests/fixtures/collections/hash-growth-quota.kgr");
    check_growth_quota(SOURCE, 5 * 1024);
    check_growth_quota(&SOURCE.replace("HashMap", "IndexMap"), 6 * 1024);
}

fn check_growth_quota(source: &str, max_heap_bytes: usize) {
    let cancel = CancellationToken::default();
    let program = linked_compact("hash-growth-quota.kgr", source, &cancel);
    let start = program.bind::<(), u64>("start").unwrap();
    let grow = program.bind::<(), ()>("grow").unwrap();
    let entries_match = program.bind::<(bool,), bool>("entries_match").unwrap();
    let read_old_cursor = program.bind::<(), bool>("read_old_cursor").unwrap();

    // The live 48 rows fit; adding row 49 needs 128 rather than 64 buckets.
    // Reads must still fit while the old index survives a failed staged rebuild.
    let mut limited = program.runtime(RuntimeLimits {
        max_heap_bytes,
        ..RuntimeLimits::default()
    });
    assert_eq!(limited.call_with_cancel(start, (), &cancel).unwrap(), 48);
    for _ in 0..2 {
        let error = limited.call_with_cancel(grow, (), &cancel).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(error.to_string(), "actor managed heap limit exceeded");
        assert!(
            limited
                .call_with_cancel(entries_match, (false,), &cancel)
                .unwrap()
        );
    }
    assert!(
        limited
            .call_with_cancel(read_old_cursor, (), &cancel)
            .unwrap()
    );

    let mut unbounded = program.runtime(RuntimeLimits::default());
    assert_eq!(unbounded.call_with_cancel(start, (), &cancel).unwrap(), 48);
    unbounded.call_with_cancel(grow, (), &cancel).unwrap();
    assert!(
        unbounded
            .call_with_cancel(entries_match, (true,), &cancel)
            .unwrap()
    );
    assert_invalidated_cursor(
        unbounded
            .call_with_cancel(read_old_cursor, (), &cancel)
            .unwrap_err(),
        "growing insert",
    );
}

#[test]
fn hash_nc03_reload_selects_current_callbacks_and_retains_the_old_literal_key() {
    const SOURCE: &str = include_str!("../../../../tests/fixtures/collections/hash-reload.kgr");
    check_reload(SOURCE);
    check_reload(
        &SOURCE
            .replace("HashMap", "IndexMap")
            .replace("HashSet", "OrderedSet"),
    );
}

fn check_reload(source: &str) {
    const NAME: &str = "hash-reload.kgr";
    const OLD_LITERAL: &str = "old image only: 魏";
    let cancel = CancellationToken::default();
    // Change the selected Hash/Eq bodies, not the key relation or a helper they call.
    for old in ["HASH_EFFECT |= 1;", "EQ_EFFECT |= 1;", OLD_LITERAL] {
        assert_eq!(source.matches(old).count(), 1, "{old}");
    }
    let replacement = source
        .replace("HASH_EFFECT |= 1;", "HASH_EFFECT |= 2;")
        .replace("EQ_EFFECT |= 1;", "EQ_EFFECT |= 2;")
        .replace(OLD_LITERAL, "replacement literal");
    let (shared, update) = edited_compact(NAME, source, &replacement, &cancel);
    let start = shared.bind::<(), ()>("start").unwrap();
    let lookup = shared.bind::<(), ValueRoot<Option<i32>>>("lookup").unwrap();
    let effects = shared.bind::<(), ValueRoot<(i32, i32)>>("effects").unwrap();
    let reset = shared.bind::<(), ()>("reset_effects").unwrap();
    let pressure = shared.bind::<(), i32>("heap_pressure").unwrap();
    let stored = shared
        .bind::<(), ValueRoot<Option<String>>>("stored_literal")
        .unwrap();
    let mut actor = shared.runtime(RuntimeLimits {
        max_heap_bytes: 8192,
        ..Default::default()
    });
    let read_effects = |actor: &mut Runtime| {
        let snapshot = actor.call_with_cancel(effects, (), &cancel).unwrap();
        actor
            .decode_value(&snapshot, Default::default(), &cancel)
            .unwrap()
    };
    let read_entry = |actor: &mut Runtime| {
        let value = actor.call_with_cancel(lookup, (), &cancel).unwrap();
        actor
            .decode_value(&value, Default::default(), &cancel)
            .unwrap()
    };
    actor.call_with_cancel(start, (), &cancel).unwrap();
    actor.call_with_cancel(reset, (), &cancel).unwrap();
    assert_eq!(read_entry(&mut actor), Some(42));
    assert_eq!(read_effects(&mut actor), (1, 1));
    actor.call_with_cancel(reset, (), &cancel).unwrap();

    shared.publish(update).unwrap();

    // Adopt the new publication and allocate several times the heap budget
    // before reading the old key. No cursor or external key root was kept.
    assert_eq!(actor.call_with_cancel(pressure, (), &cancel).unwrap(), 528);
    let key = actor.call_with_cancel(stored, (), &cancel).unwrap();
    assert_eq!(
        actor
            .decode_value(&key, Default::default(), &cancel)
            .unwrap()
            .as_deref(),
        Some(OLD_LITERAL)
    );
    assert_eq!(
        read_effects(&mut actor),
        (0, 0),
        "publication replayed callbacks"
    );
    assert_eq!(read_entry(&mut actor), Some(42));
    assert_eq!(read_effects(&mut actor), (2, 2));
}

#[test]
fn tree_reload_selects_current_cmp_and_preserves_order_and_representatives() {
    type Probe = (Option<i32>, i32, bool, i32);
    const SOURCE: &str = include_str!("../../../../tests/fixtures/collections/tree-reload.kgr");
    let cancel = CancellationToken::default();
    // Change Ord::cmp itself without changing the ordering of stored keys.
    assert_eq!(SOURCE.matches("CMP_EFFECT |= 1;").count(), 1);
    let replacement = SOURCE.replace("CMP_EFFECT |= 1;", "CMP_EFFECT |= 2;");
    let (shared, update) = edited_compact("tree-reload.kgr", SOURCE, &replacement, &cancel);
    let start = shared.bind::<(), ()>("start").unwrap();
    let effect = shared.bind::<(), i32>("take_effect").unwrap();
    let lookup = shared.bind::<(), ValueRoot<Probe>>("lookup").unwrap();
    let insert = shared
        .bind::<(i32, i32), ValueRoot<Probe>>("insert")
        .unwrap();
    let ordered = shared.bind::<(bool,), bool>("ordered").unwrap();
    let mut actor = shared.runtime(Default::default());
    let read = |actor: &mut Runtime| {
        let result = actor.call_with_cancel(lookup, (), &cancel).unwrap();
        actor
            .decode_value(&result, Default::default(), &cancel)
            .unwrap()
    };
    let write = |actor: &mut Runtime, key, value| {
        let result = actor
            .call_with_cancel(insert, (key, value), &cancel)
            .unwrap();
        actor
            .decode_value(&result, Default::default(), &cancel)
            .unwrap()
    };

    actor.call_with_cancel(start, (), &cancel).unwrap();
    assert_eq!(read(&mut actor), (Some(30), 1, true, 1));
    assert!(actor.call_with_cancel(ordered, (false,), &cancel).unwrap());
    actor.call_with_cancel(effect, (), &cancel).unwrap();

    shared.publish(update).unwrap();

    assert_eq!(
        actor.call_with_cancel(effect, (), &cancel).unwrap(),
        0,
        "publication replayed comparisons"
    );
    assert_eq!(read(&mut actor), (Some(30), 2, true, 2));
    assert_eq!(write(&mut actor, 3, 42), (Some(30), 2, false, 2));
    assert_eq!(write(&mut actor, 2, 20), (None, 2, true, 2));
    assert_eq!(read(&mut actor), (Some(42), 2, true, 2));
    assert!(actor.call_with_cancel(ordered, (true,), &cancel).unwrap());
}
