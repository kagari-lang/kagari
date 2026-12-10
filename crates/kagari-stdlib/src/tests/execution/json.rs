use super::common::{cold_compact_artifact, compile_compact};
use crate::{authored_standard, portable};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{DriveStatus, Limits, Program, StringRoot},
    error::RuntimeErrorKind,
};

fn json_program(cancel: &CancellationToken) -> Program {
    let (source, root) = authored_standard::capture(
        "json-contracts.kgr",
        include_str!("../../../tests/fixtures/json/contracts.kgr"),
        false,
    );
    let artifact = cold_compact_artifact(compile_compact(source, root, true, cancel), cancel);
    portable::installation(None, cancel)
        .unwrap()
        .into_engine()
        .link(artifact, cancel)
        .unwrap()
}

#[test]
fn json_values_and_errors_follow_the_bounded_dom_contract() {
    let cancel = CancellationToken::default();
    let program = json_program(&cancel);
    let mut actor = program.runtime(Limits::default());
    for name in [
        "parse_grammar_and_location",
        "numeric_width_and_float_round_trip",
        "format_decoded_keys_and_escapes",
        "depth_and_shared_graph",
        "output_size_counts_expanded_values",
    ] {
        let call = program.bind::<(), bool>(name).unwrap();
        assert!(actor.call(call, (), &cancel).unwrap(), "{name}");
    }
}

#[test]
fn cancelling_a_running_parse_does_not_return_a_json_error() {
    let cancel = CancellationToken::default();
    let program = json_program(&cancel);
    let parse = program
        .bind_async::<(StringRoot,), bool>("parse_request")
        .unwrap();
    let mut actor = program.runtime(Limits::default());
    let mut malformed = " ".repeat(32 * 1024);
    malformed.push('?');
    let text = actor.root_string(&malformed, &cancel).unwrap();
    let task = actor.submit(parse, (&text,), &cancel).unwrap();

    let entered = (0..64).any(|_| {
        assert_eq!(actor.drive_bounded(16).unwrap(), DriveStatus::Runnable);
        actor
            .parked_location(task.debug_target(), 0)
            .is_some_and(|location| {
                location.function().declaration.name() == Some("skip_whitespace")
            })
    });
    assert!(
        entered,
        "the cancelled task must have entered the JSON scan"
    );
    assert!(task.outcome().is_none());
    task.cancel();
    assert_eq!(actor.drive_bounded(64).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    assert_eq!(
        outcome.result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );

    let next = CancellationToken::default();
    let valid = actor.root_string("null", &next).unwrap();
    let task = actor.submit(parse, (&valid,), &next).unwrap();
    assert_eq!(actor.drive_bounded(4096).unwrap(), DriveStatus::Idle);
    assert!(task.outcome().unwrap().result().unwrap());
}
