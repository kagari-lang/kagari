use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Wake, Waker},
    thread,
};

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{
    CompactProviders, Completion, DriveStatus, FutureRoot, Program, RuntimeLimits, StringRoot, Task,
};
use kagari_source::source::SourceFile;

use crate::compact_fixture::{compile_fixture, stripped_product};

const URI: &str = "compact-facade-string-completion.kgr";
const SOURCE: &str = include_str!("../fixtures/compact-facade-string-completion.kgr");

fn program(cancel: &CancellationToken) -> Program {
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], cancel);
    CompactProviders::core(cancel)
        .unwrap()
        .into_engine()
        .link(stripped_product(draft, cancel), cancel)
        .unwrap()
}

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl WakeCount {
    fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn detached_string_completion_wakes_once_and_cancelled_waiters_do_not_stop_it() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let receive = program
        .bind_async::<(FutureRoot<StringRoot>,), StringRoot>("receive")
        .unwrap();
    let resumes = program.bind::<(), i32>("resumes").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let mut sibling = program.runtime(RuntimeLimits::default());
    let scope = actor.task_scope();
    let (input, complete): (_, Completion<String>) = actor.pending::<String>().unwrap();
    assert_eq!(
        sibling
            .create_future(receive, (&input,), &cancel)
            .err()
            .expect("a sibling cannot resolve this Future")
            .code(),
        "KG_RUNTIME_STALE_HANDLE"
    );

    let cold = actor.create_future(receive, (&input,), &cancel).unwrap();
    drop(input);
    let abandoned = scope.spawn(&mut actor, &cold).unwrap();
    drop(cold);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    abandoned.cancel();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let cancelled = abandoned.outcome().unwrap();
    assert_eq!(
        cancelled.result().err().unwrap().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 0);

    // No other input existed when the first wait detached.
    let peers = [(); 2].map(|()| {
        let input = actor.pending_string_waiter(&complete).unwrap();
        actor
            .submit_with_cancel(receive, (&input,), &cancel)
            .unwrap()
    });
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let wake = Arc::new(WakeCount::default());
    actor.set_task_waker(Waker::from(wake.clone()));
    assert_eq!(wake.count(), 0);

    // The first multibyte character straddles the actor's copy boundary.
    let text = "a".repeat(4095) + "🦀é";
    let sent = text.clone();
    let complete = thread::spawn(move || {
        assert!(complete.complete(sent).unwrap());
        assert!(!complete.complete("replacement".into()).unwrap());
        complete
    })
    .join()
    .unwrap();
    assert_eq!(wake.count(), 1);
    assert!(peers.iter().all(|peer| peer.outcome().is_none()));
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 0);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 2);
    for peer in peers {
        let result = peer.outcome().unwrap().result().unwrap();
        assert_eq!(actor.string(&result).unwrap(), text);
    }

    let late_input = actor.pending_string_waiter(&complete).unwrap();
    drop(complete);
    let late = actor
        .submit_with_cancel(receive, (&late_input,), &cancel)
        .unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let result = late.outcome().unwrap().result().unwrap();
    assert_eq!(actor.string(&result).unwrap(), text);
    assert_eq!(actor.call_with_cancel(resumes, (), &cancel).unwrap(), 3);
    assert_eq!(wake.count(), 1);
}

#[derive(Default)]
struct WatchTask(Option<Arc<Task<StringRoot>>>);

impl Drop for WatchTask {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            assert_eq!(
                task.outcome()
                    .expect("task retired before actor data")
                    .result()
                    .err()
                    .unwrap()
                    .code(),
                "KG_RUNTIME_CANCELLED"
            );
        }
    }
}

#[test]
fn dropping_string_producer_cancels_wait_but_producer_does_not_keep_actor_alive() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let receive = program
        .bind_async::<(FutureRoot<StringRoot>,), StringRoot>("receive")
        .unwrap();
    let mut actor = program
        .into_shared()
        .runtime_with_data(RuntimeLimits::default(), WatchTask::default());
    let (input, complete) = actor.pending::<String>().unwrap();
    let task = actor
        .submit_with_cancel(receive, (&input,), &cancel)
        .unwrap();
    drop(input);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let wake = Arc::new(WakeCount::default());
    actor.set_task_waker(Waker::from(wake.clone()));
    thread::spawn(move || drop(complete)).join().unwrap();
    assert_eq!(wake.count(), 1);
    assert!(task.outcome().is_none());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        task.outcome().unwrap().result().err().unwrap().code(),
        "KG_RUNTIME_CANCELLED"
    );

    let (input, complete) = actor.pending::<String>().unwrap();
    let task = Arc::new(
        actor
            .submit_with_cancel(receive, (&input,), &cancel)
            .unwrap(),
    );
    drop(input);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    let wake = Arc::new(WakeCount::default());
    let armed = Arc::downgrade(&wake);
    actor.set_task_waker(Waker::from(wake));
    assert!(armed.upgrade().is_some());
    actor.actor_data_mut::<WatchTask>().unwrap().0 = Some(task.clone());
    drop(actor);
    assert!(armed.upgrade().is_none());
    assert_eq!(
        task.outcome().unwrap().result().err().unwrap().code(),
        "KG_RUNTIME_CANCELLED"
    );
    assert!(
        thread::spawn(move || complete.complete("too late".into()).unwrap())
            .join()
            .unwrap()
    );
    assert_eq!(
        task.outcome().unwrap().result().err().unwrap().code(),
        "KG_RUNTIME_CANCELLED"
    );
}
