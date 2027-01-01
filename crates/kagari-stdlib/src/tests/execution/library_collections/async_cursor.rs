use super::linked_compact;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{DebugPoint, DriveStatus, FutureRoot, RuntimeLimits, ValueRoot},
    error::RuntimeErrorKind,
};

#[test]
fn vec_nc06_owned_park_keeps_the_cursor_and_observes_alias_edits() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "vec-cursor-park.kgr",
        include_str!("../../../../tests/fixtures/collections/vec-cursor-park.kgr"),
        &cancel,
    );
    let read = program
        .bind_async::<(FutureRoot<i32>, i32, bool, i32), ValueRoot<Option<String>>>(
            "read_after_park",
        )
        .unwrap();
    let set = program.bind::<(i32,), bool>("set_alias").unwrap();
    let push = program.bind::<(i32,), bool>("push_alias").unwrap();
    let release = program.bind::<(), bool>("release_alias").unwrap();
    let ballast = "b".repeat(6 * 1024);
    let pressure = "p".repeat(4 * 1024);

    for (edit, pulls, expected) in [
        (None, 1, Ok(Some("original:41/mapped:41"))),
        (Some(set), 1, Ok(Some("replacement:41/mapped:41"))),
        (Some(push), 1, Err("collection changed during iteration")),
        (Some(push), 2, Err("collection changed during iteration")),
        (Some(push), 3, Ok(None)),
    ] {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8 * 1024,
            ..RuntimeLimits::default()
        });
        let (input, done) = actor.pending::<i32>().unwrap();
        let task = actor
            .submit_with_cancel(read, (&input, 41, edit.is_some(), pulls), &cancel)
            .unwrap();
        drop(input);
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(actor.parked_location(task.debug_target(), 0).is_some());
        if let Some(edit) = edit {
            assert!(actor.call_with_cancel(edit, (41,), &cancel).unwrap());
        }

        let ballast = actor.root_string_with_cancel(&ballast, &cancel).unwrap();
        let Err(error) = actor.root_string_with_cancel(&pressure, &cancel) else {
            panic!("both live Strings must not fit in the 8 KiB heap");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        drop(ballast);
        // The retry needs a sweep. Without an alias, the parked map is the only
        // root for the cursor, its Vec and the captured suffix.
        drop(actor.root_string_with_cancel(&pressure, &cancel).unwrap());
        assert!(task.outcome().is_none());

        assert!(done.complete(7).unwrap());
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        assert!(actor.parked_location(task.debug_target(), 0).is_none());
        let outcome = task.outcome().unwrap();
        match expected {
            Ok(text) => {
                let result = outcome.result().unwrap();
                let value = actor
                    .decode_value(&result, Default::default(), &cancel)
                    .unwrap();
                assert_eq!(value.as_deref(), text);
            }
            Err(message) => {
                let Err(error) = outcome.result() else {
                    panic!("the first next after the push must trap");
                };
                assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
                assert_eq!(error.to_string(), format!("native call failed: {message}"));
            }
        }
        assert_eq!(
            actor.call_with_cancel(release, (), &cancel).unwrap(),
            edit.is_some()
        );
    }
}

#[test]
fn weighted_choice_commits_only_after_an_accepted_draw() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "shuffle-cancellation.kgr",
        include_str!("../../../../tests/fixtures/collections/shuffle-cancellation.kgr"),
        &cancel,
    );
    let weighted = program.bind_async::<(), i32>("weighted").unwrap();
    let next = program.bind::<(), u64>("next_word").unwrap();
    // Two sum edges, then the first selection edge skips the zero-weight entry.
    for (name, stop, committed) in [
        ("choose_weighted", 1, false),
        ("draw", 2, false),
        ("choose_weighted", 3, true),
    ] {
        let mut actor = program.runtime(RuntimeLimits::default());
        let task = actor.submit(weighted, ()).unwrap();
        let mut edges = 0;
        let status = actor
            .drive_observed(&mut |point| {
                if matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong)
                    && point.site(0).unwrap().function.declaration.name() == Some(name)
                {
                    edges += 1;
                    if edges == stop {
                        task.cancel();
                    }
                }
            })
            .unwrap();
        assert_eq!(status, DriveStatus::Idle);
        assert!(edges >= stop, "{name} edge {stop}");
        assert_eq!(
            task.outcome().unwrap().result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
        actor.collect_idle().unwrap();
        let expected = if committed || !EXECUTION_CANCELLATION {
            0xd873_43e6_464b_c959
        } else {
            0x5317_5d61_490b_23df
        };
        assert_eq!(
            actor.call(next, ()).unwrap(),
            expected,
            "{name} edge {stop}"
        );
    }
}

#[test]
fn shuffle_preserves_committed_swaps_and_draws_across_cancellation_modes() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "shuffle-cancellation.kgr",
        include_str!("../../../../tests/fixtures/collections/shuffle-cancellation.kgr"),
        &cancel,
    );
    let shuffle = program.bind_async::<(), i32>("shuffle_values").unwrap();
    let order = program.bind::<(), i32>("digit_order").unwrap();
    let next = program.bind::<(), u64>("next_word").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let task = actor.submit_with_cancel(shuffle, (), &cancel).unwrap();

    // The first back edge in shuffle follows the completed swap, not a draw retry.
    let mut observed = false;
    assert_eq!(
        actor
            .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
                assert!(point.is_for(task.debug_target()));
                if !observed
                    && matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong)
                    && point.site(0).unwrap().function.declaration.name() == Some("shuffle")
                {
                    task.cancel();
                    observed = true;
                }
            })
            .unwrap(),
        DriveStatus::Idle
    );
    assert!(
        observed,
        "the first shuffle swap must complete before cancellation"
    );
    let outcome = task.outcome().unwrap();
    let error = outcome.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    // Publication discards success in either mode. The committed order and RNG
    // state distinguish active cancellation from letting shuffle finish.
    let (digits, word) = if EXECUTION_CANCELLATION {
        (1243, 0x61da_6f3d_c380_d507)
    } else {
        (20143, 0x7eca_04eb_af4a_5eea)
    };
    assert_eq!(actor.call_with_cancel(order, (), &cancel).unwrap(), digits);
    assert_eq!(actor.call_with_cancel(next, (), &cancel).unwrap(), word);
}
