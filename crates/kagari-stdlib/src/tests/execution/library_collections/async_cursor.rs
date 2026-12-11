use super::linked_compact;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{
        DebugPoint, DriveStatus, DtoRoot, FutureRoot, Limits, ManagedType, NativeRoot, NativeTarget,
    },
    error::RuntimeErrorKind,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn vec_nc06_owned_park_keeps_the_cursor_and_observes_alias_edits() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "vec-cursor-park.kgr",
        include_str!("../../../../tests/fixtures/collections/vec-cursor-park.kgr"),
        &cancel,
    );
    let read = program
        .bind_async::<(FutureRoot<i32>, i32, bool), DtoRoot<Option<String>>>("read_after_park")
        .unwrap();
    let set = program.bind::<(i32,), bool>("set_alias").unwrap();
    let push = program.bind::<(i32,), bool>("push_alias").unwrap();
    let release = program.bind::<(), bool>("release_alias").unwrap();
    let ballast = "b".repeat(6 * 1024);
    let pressure = "p".repeat(4 * 1024);

    for (edit, expected) in [
        (None, Ok("original:41")),
        (Some(set), Ok("replacement:41")),
        (
            Some(push),
            Err("Vec iterator invalidated by structural mutation"),
        ),
    ] {
        let mut actor = program.runtime(Limits {
            max_heap_bytes: 8 * 1024,
            ..Limits::default()
        });
        let (input, done) = actor.pending_scalar::<i32>().unwrap();
        let task = actor
            .submit(read, (&input, 41, edit.is_some()), &cancel)
            .unwrap();
        drop(input);
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(actor.parked_location(task.debug_target(), 0).is_some());
        if let Some(edit) = edit {
            assert!(actor.call(edit, (41,), &cancel).unwrap());
        }

        let ballast = actor.root_string(&ballast, &cancel).unwrap();
        let Err(error) = actor.root_string(&pressure, &cancel) else {
            panic!("both live Strings must not fit in the 8 KiB heap");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        drop(ballast);
        // The retry needs a sweep. Without an alias, only the parked cursor
        // reaches the Vec and its interpolated String.
        drop(actor.root_string(&pressure, &cancel).unwrap());
        assert!(task.outcome().is_none());

        assert!(done.complete(7).unwrap());
        assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
        assert!(actor.parked_location(task.debug_target(), 0).is_none());
        let outcome = task.outcome().unwrap();
        match expected {
            Ok(text) => {
                let result = outcome.result().unwrap();
                let value = actor
                    .decode_dto(&result, Default::default(), &cancel)
                    .unwrap();
                assert_eq!(value.as_deref(), Some(text));
            }
            Err(message) => {
                let Err(error) = outcome.result() else {
                    panic!("the first next after the push must trap");
                };
                assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
                assert_eq!(error.to_string(), format!("native call failed: {message}"));
            }
        }
        assert_eq!(actor.call(release, (), &cancel).unwrap(), edit.is_some());
    }
}

struct IntVec;

impl ManagedType for IntVec {
    const TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "Vec");

    fn type_arguments() -> Vec<Ty> {
        vec![Ty::builtin(BuiltinType::I32)]
    }
}

struct SeededRng;

impl ManagedType for SeededRng {
    const TARGET: NativeTarget = NativeTarget::new("kagari-std", &["random"], "Rng");
}

#[test]
fn shuffle_preserves_committed_swaps_and_draws_across_cancellation_modes() {
    let cancel = CancellationToken::default();
    let program = linked_compact(
        "shuffle-cancellation.kgr",
        include_str!("../../../../tests/fixtures/collections/shuffle-cancellation.kgr"),
        &cancel,
    );
    let make_values = program
        .bind::<(), NativeRoot<IntVec>>("make_values")
        .unwrap();
    let make_rng = program
        .bind::<(), NativeRoot<SeededRng>>("make_rng")
        .unwrap();
    let shuffle = program
        .bind_async::<(NativeRoot<SeededRng>, NativeRoot<IntVec>), i32>("shuffle_values")
        .unwrap();
    let order = program
        .bind::<(NativeRoot<IntVec>,), i32>("digit_order")
        .unwrap();
    let next = program
        .bind::<(NativeRoot<SeededRng>,), u64>("next_word")
        .unwrap();
    let mut actor = program.runtime(Limits::default());
    let values = actor.call(make_values, (), &cancel).unwrap();
    let rng = actor.call(make_rng, (), &cancel).unwrap();
    let task = actor.submit(shuffle, (&rng, &values), &cancel).unwrap();

    // Observation is pre-instruction: cancel at the point after the first
    // Native swap returns, without adding a yield to the library algorithm.
    let mut swapping = false;
    let mut observed = false;
    assert_eq!(
        actor
            .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
                assert!(point.is_for(task.debug_target()));
                if observed {
                    return;
                }
                if swapping {
                    task.cancel();
                    observed = true;
                } else if point.opcode() == Opcode::CallNative
                    && point.site(0).unwrap().function.declaration.name() == Some("shuffle")
                    && point.watch(0, "remaining").unwrap().scalar::<u64>() == Some(4)
                {
                    swapping = true;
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
    assert_eq!(actor.call(order, (&values,), &cancel).unwrap(), digits);
    assert_eq!(actor.call(next, (&rng,), &cancel).unwrap(), word);
}
