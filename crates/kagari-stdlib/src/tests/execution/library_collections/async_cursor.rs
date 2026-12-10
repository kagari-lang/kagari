use super::linked_compact;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{DriveStatus, DtoRoot, FutureRoot, Limits},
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
        assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Waiting);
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
        assert_eq!(actor.drive_bounded(128).unwrap(), DriveStatus::Idle);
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
