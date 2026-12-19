//! Persistent async values retain bodies while calls use the current actor state.
use super::stripped_change;
use crate::{Engine, Executable};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{DriveStatus, FutureRoot, TaskScopeRoot};
use rstest::rstest;

const SOURCE: &str = include_str!("../../../tests/fixtures/embedding/async/persistent-values.kgr");

#[rstest]
#[case::source(false)]
#[case::decoded_artifact(true)]
fn persistent_static_future_and_task_keep_old_code_but_observe_shared_state(#[case] decoded: bool) {
    let cancel = CancellationToken::default();
    let replacement = SOURCE
        .replace("    10\n", "    20\n")
        .replace(
            "version() + STATE + response",
            "version() + STATE + response + 100",
        )
        .replace("work(input).await", "work(input).await + 1000");
    let (program, update) = if decoded {
        let (program, update) = stripped_change(SOURCE, &replacement, &cancel);
        (program, Some(update))
    } else {
        (
            Engine::builder()
                .build()
                .unwrap()
                .compile(SOURCE)
                .unwrap()
                .into_shared(),
            None,
        )
    };
    let save_future = program
        .bind::<(FutureRoot<i32>,), ()>("save_future")
        .unwrap();
    let save_task = program
        .bind::<(TaskScopeRoot, FutureRoot<i32>), bool>("save_task")
        .unwrap();
    let await_future = program.bind_async::<(), i32>("await_future").unwrap();
    let await_task = program.bind_async::<(), i32>("await_task").unwrap();
    let set_state = program.bind::<(i32,), ()>("set_state").unwrap();
    let state = program.bind::<(), i32>("state").unwrap();
    let requests = program.bind::<(), i32>("requests").unwrap();
    let mut actor = program.actor();
    let scope = actor.task_scope();
    let scope_handle = scope.handle(&mut actor).unwrap();

    let (future_input, future_reply) = actor.pending::<i32>().unwrap();
    let (task_input, task_reply) = actor.pending::<i32>().unwrap();
    actor
        .call_with_cancel(save_future, (&future_input,), &cancel)
        .unwrap();
    assert!(
        actor
            .call_with_cancel(save_task, (&scope_handle, &task_input), &cancel)
            .unwrap()
    );
    drop((future_input, task_input));
    assert_eq!(actor.call_with_cancel(requests, (), &cancel).unwrap(), 0);

    if let Some(update) = update {
        program.publish(update).unwrap();
    } else {
        program.reload_source(&replacement).unwrap();
    }
    actor.call_with_cancel(set_state, (5,), &cancel).unwrap();

    let future = actor.submit_with_cancel(await_future, (), &cancel).unwrap();
    let task = actor.submit_with_cancel(await_task, (), &cancel).unwrap();
    assert!(future.outcome().is_none());
    assert!(task.outcome().is_none());
    assert_eq!(actor.call_with_cancel(requests, (), &cancel).unwrap(), 0);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert_eq!(actor.call_with_cancel(requests, (), &cancel).unwrap(), 2020);
    assert!(future_reply.complete(20).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    // The retained block calls the current work body, then returns through its old body.
    assert_eq!(future.outcome().unwrap().result().unwrap(), 166);
    assert_eq!(actor.call_with_cancel(state, (), &cancel).unwrap(), 6);
    assert!(task.outcome().is_none());

    actor.call_with_cancel(set_state, (50,), &cancel).unwrap();
    assert!(task_reply.complete(30).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    // The Task selected work before publication. Its inner calls use the current version.
    assert_eq!(task.outcome().unwrap().result().unwrap(), 121);
    assert_eq!(actor.call_with_cancel(state, (), &cancel).unwrap(), 51);
    assert_eq!(actor.call_with_cancel(requests, (), &cancel).unwrap(), 2020);
    scope.close(&mut actor).unwrap();
}
