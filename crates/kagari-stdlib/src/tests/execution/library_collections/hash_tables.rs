use super::{linked_compact, verified_compact};
use crate::{authored_standard, portable, tests::execution::common::compile_compact};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{DtoRoot, ExecutionError, Limits, Runtime},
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
            .run_entry(&cancel)
            .unwrap();
        assert_eq!(value.scalar::<i32>(), Some(42), "{route}: 1 = map, 2 = set");
    }
}

const ENTRY_NAME: &str = "map-entry-cursor.kgr";
const ENTRY_SOURCE: &str =
    include_str!("../../../../tests/fixtures/collections/map-entry-cursor.kgr");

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
        let read = program
            .bind::<(), DtoRoot<Option<(i32, String)>>>("read")
            .unwrap();
        let ref_key = program
            .bind::<(), DtoRoot<Option<(String, u8)>>>("ref_key")
            .unwrap();
        let mut actor = program.runtime(Default::default());
        actor.call(start, (), &cancel).unwrap();
        for expected in [
            Some((-7, "current".into())),
            Some((19, "second".into())),
            None,
            None,
        ] {
            let item = actor.call(read, (), &cancel).unwrap();
            assert_eq!(
                actor
                    .decode_dto(&item, Default::default(), &cancel)
                    .unwrap(),
                expected
            );
        }
        let item = actor.call(ref_key, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&item, Default::default(), &cancel)
                .unwrap(),
            Some(("key".into(), 231u8))
        );
    }
}

#[test]
fn hash_nc04b_cursor_retries_the_same_entry_after_the_option_exceeds_quota() {
    let cancel = CancellationToken::default();
    let program = linked_compact(ENTRY_NAME, ENTRY_SOURCE, &cancel);
    let start = program.bind::<(), ()>("start").unwrap();
    let read = program
        .bind::<(), DtoRoot<Option<(i32, String)>>>("read")
        .unwrap();
    let plain_pair = program
        .bind::<(), DtoRoot<(i32, String)>>("plain_pair")
        .unwrap();
    let ballast = "x".repeat(4096);
    let with_ballast = |bytes| {
        let mut actor = program.runtime(Limits {
            max_heap_bytes: bytes,
            ..Limits::default()
        });
        actor.call(start, (), &cancel).unwrap();
        let root = actor.root_string(&ballast, &cancel);
        (actor, root)
    };
    let pair_fits = |bytes| {
        let (mut actor, root) = with_ballast(bytes);
        let result = root.and_then(|_keep| actor.call(plain_pair, (), &cancel));
        match result {
            Ok(pair) => {
                assert_eq!(
                    actor
                        .decode_dto(&pair, Default::default(), &cancel)
                        .unwrap(),
                    (-7, "current".into())
                );
                true
            }
            Err(error) => {
                assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
                assert_eq!(error.to_string(), "actor managed heap limit exceeded");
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
    // The same tuple fits by itself; the additional Some allocation does not.
    let (mut actor, root) = with_ballast(high);
    let keep = root.unwrap();
    let Err(error) = actor.call(read, (), &cancel) else {
        panic!("the pair fits but its Some wrapper must exceed quota");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.to_string(), "actor managed heap limit exceeded");
    drop(keep);
    for expected in [
        Some((-7, "current".into())),
        Some((19, "second".into())),
        None,
    ] {
        let item = actor.call(read, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&item, Default::default(), &cancel)
                .unwrap(),
            expected
        );
    }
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
fn hash_nc03_collisions_preserve_order_without_replaying_callbacks() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-collision-order.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-collision-order.kgr"),
        &cancel,
    );
    let value = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(
        value.scalar::<i32>(),
        Some(42),
        "1 = initial probes, 2 = remove, 3 = insert after remove, 4 = growth replay, \
         5 = miss after growth, 6 = overwrite/alias probe, 7–9 = retained entries, 10 = set no-op"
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
    let effects = program.bind::<(), DtoRoot<(i32, bool)>>("effects").unwrap();
    let original = program.bind::<(), bool>("original_value_is_live").unwrap();
    let overwrite = program
        .bind::<(), DtoRoot<Option<i32>>>("overwrite_and_read")
        .unwrap();

    for guarded_write in [true, false] {
        let mut actor = program.runtime(Default::default());
        actor.call(start, (), &cancel).unwrap();
        let error = actor.call(attempt, (guarded_write,), &cancel).unwrap_err();
        let expected = if guarded_write {
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
            assert_eq!(
                error.to_string(),
                "native call failed: generic Native owner is guarded against this access"
            );
            // Outer Hash, nested read Hash/Eq, outer Eq; no nested write Hash.
            (2145, true)
        } else {
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{error}");
            assert_eq!(error.to_string(), "integer division by zero");
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some("fail_eq")
            );
            (47, false)
        };
        let snapshot = actor.call(effects, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&snapshot, Default::default(), &cancel)
                .unwrap(),
            expected
        );
        assert!(actor.call(original, (), &cancel).unwrap());
        let value = actor.call(overwrite, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&value, Default::default(), &cancel)
                .unwrap(),
            Some(42)
        );
    }
}

fn assert_invalidated_cursor(error: ExecutionError, collection: &str, operation: &str) {
    assert_eq!(
        error.kind(),
        RuntimeErrorKind::HostCallFailure,
        "{operation}: {error}"
    );
    assert_eq!(
        error.to_string(),
        format!("native call failed: {collection} iterator invalidated by structural mutation"),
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
        .bind::<(), DtoRoot<(i32, i32, u64, u64)>>("effects")
        .unwrap();
    for (mode, expected) in [
        (1, (1123, 0, 1, 0)),
        (2, (1123, 528, 0, 0)),
        (3, (1123, 528, 0, 0)),
    ] {
        let mut actor = program.runtime(Limits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        let result = actor.call(attempt, (mode,), &cancel);
        match mode {
            // Value equality cleared the right table after the probe released it.
            1 => assert!(result.unwrap()),
            // Left was cleared during Hash, but the saved value still compares unequal.
            2 => assert!(!result.unwrap()),
            _ => assert_invalidated_cursor(result.unwrap_err(), "HashMap", "comparison"),
        }
        let snapshot = actor.call(effects, (), &cancel).unwrap();
        assert_eq!(
            actor
                .decode_dto(&snapshot, Default::default(), &cancel)
                .unwrap(),
            expected,
            "mode {mode}"
        );
    }
}

#[test]
fn hash_nc03_committed_structural_edits_invalidate_existing_cursors() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-cursor-edits.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-cursor-edits.kgr"),
        &cancel,
    );
    let edit_map = program.bind::<(i32,), bool>("edit_map").unwrap();
    let read_map = program.bind::<(), ()>("read_map_cursor").unwrap();
    for (edit, operation) in [(0, "map insert"), (1, "map remove"), (2, "map clear")] {
        let mut actor = program.runtime(Default::default());
        assert!(
            actor.call(edit_map, (edit,), &cancel).unwrap(),
            "{operation}"
        );
        assert_invalidated_cursor(
            actor.call(read_map, (), &cancel).unwrap_err(),
            "HashMap",
            operation,
        );
    }

    let remove_set = program.bind::<(), bool>("remove_set").unwrap();
    let read_set = program.bind::<(), ()>("read_set_cursor").unwrap();
    let mut actor = program.runtime(Default::default());
    assert!(actor.call(remove_set, (), &cancel).unwrap());
    assert_invalidated_cursor(
        actor.call(read_set, (), &cancel).unwrap_err(),
        "HashSet",
        "set remove",
    );
}

#[test]
fn hash_nc03_growth_quota_preserves_entries_and_the_old_cursor() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "hash-growth-quota.kgr",
        include_str!("../../../../tests/fixtures/collections/hash-growth-quota.kgr"),
        &cancel,
    );
    let start = program.bind::<(), u64>("start").unwrap();
    let grow = program.bind::<(), ()>("grow").unwrap();
    let hash_calls = program.bind::<(), i32>("hash_calls").unwrap();
    let entries_match = program.bind::<(bool,), bool>("entries_match").unwrap();
    let read_old_cursor = program.bind::<(), bool>("read_old_cursor").unwrap();

    // The live 48 rows fit; adding row 49 needs 128 rather than 64 buckets.
    // The quota leaves room for subsequent reads, but not both lane sets at once.
    let mut limited = program.runtime(Limits {
        max_heap_bytes: 5 * 1024,
        ..Limits::default()
    });
    assert_eq!(limited.call(start, (), &cancel).unwrap(), 48);
    let error = limited.call(grow, (), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.to_string(), "actor managed heap limit exceeded");
    assert_eq!(limited.call(hash_calls, (), &cancel).unwrap(), 1);
    assert!(limited.call(entries_match, (false,), &cancel).unwrap());
    assert!(limited.call(read_old_cursor, (), &cancel).unwrap());

    let mut unbounded = program.runtime(Limits::default());
    assert_eq!(unbounded.call(start, (), &cancel).unwrap(), 48);
    unbounded.call(grow, (), &cancel).unwrap();
    assert_eq!(unbounded.call(hash_calls, (), &cancel).unwrap(), 1);
    assert!(unbounded.call(entries_match, (true,), &cancel).unwrap());
    assert_invalidated_cursor(
        unbounded.call(read_old_cursor, (), &cancel).unwrap_err(),
        "HashMap",
        "growing insert",
    );
}

#[test]
fn hash_nc03_reload_selects_current_callbacks_and_retains_the_old_literal_key() {
    const NAME: &str = "hash-reload.kgr";
    const SOURCE: &str = include_str!("../../../../tests/fixtures/collections/hash-reload.kgr");
    const OLD_LITERAL: &str = "old image only: 魏";
    let cancel = CancellationToken::default();
    let shared = linked_compact(NAME, SOURCE, &cancel).into_shared();
    let start = shared.bind::<(), ()>("start").unwrap();
    let lookup = shared.bind::<(), DtoRoot<Option<i32>>>("lookup").unwrap();
    let effects = shared.bind::<(), DtoRoot<(i32, i32)>>("effects").unwrap();
    let pressure = shared.bind::<(), i32>("heap_pressure").unwrap();
    let stored = shared
        .bind::<(), DtoRoot<Option<String>>>("stored_literal")
        .unwrap();
    let mut actor = shared.runtime(Limits {
        max_heap_bytes: 8192,
        ..Default::default()
    });
    let read_effects = |actor: &mut Runtime| {
        let snapshot = actor.call(effects, (), &cancel).unwrap();
        actor
            .decode_dto(&snapshot, Default::default(), &cancel)
            .unwrap()
    };
    let read_entry = |actor: &mut Runtime| {
        let value = actor.call(lookup, (), &cancel).unwrap();
        actor
            .decode_dto(&value, Default::default(), &cancel)
            .unwrap()
    };
    actor.call(start, (), &cancel).unwrap();
    assert_eq!(read_effects(&mut actor), (2, 1));
    assert_eq!(read_entry(&mut actor), Some(42));
    assert_eq!(read_effects(&mut actor), (3, 3));

    // Change the selected Hash/Eq bodies, not the key relation or a helper they call.
    for old in ["HASH_EFFECT += 1;", "EQ_EFFECT += 1;", OLD_LITERAL] {
        assert_eq!(SOURCE.matches(old).count(), 1, "{old}");
    }
    let replacement = SOURCE
        .replace("HASH_EFFECT += 1;", "HASH_EFFECT += 10;")
        .replace("EQ_EFFECT += 1;", "EQ_EFFECT += 20;")
        .replace(OLD_LITERAL, "replacement literal");
    let replacement = verified_compact(NAME, &replacement, &cancel);
    let update = shared
        .prepare_update(replacement.program().clone(), &cancel)
        .unwrap();
    shared.publish(update).unwrap();

    // Adopt the new publication and allocate several times the heap budget
    // before reading the old key. No cursor or external key root was kept.
    assert_eq!(actor.call(pressure, (), &cancel).unwrap(), 528);
    let key = actor.call(stored, (), &cancel).unwrap();
    assert_eq!(
        actor
            .decode_dto(&key, Default::default(), &cancel)
            .unwrap()
            .as_deref(),
        Some(OLD_LITERAL)
    );
    assert_eq!(
        read_effects(&mut actor),
        (3, 3),
        "publication replayed callbacks"
    );
    assert_eq!(read_entry(&mut actor), Some(42));
    assert_eq!(read_effects(&mut actor), (13, 43));
}
