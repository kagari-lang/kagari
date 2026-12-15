use std::{
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
};

use kagari_base::cancellation::CancellationToken;

use crate::{
    api::{
        program::{AsyncFunc, Program},
        runtime::completion::Completion,
        value::FutureRoot,
    },
    native::bundled::CompactProviders,
    vm::{Fault, RuntimeLimits, driver::DriveStatus},
};

use super::{compile, stripped};

const URI: &str = "compact-kernel-async-reload.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-async-reload.kgr");

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

type Delayed = AsyncFunc<(FutureRoot<i32>, bool), i32>;

fn delayed_program() -> (Program, Delayed) {
    let cancel = CancellationToken::default();
    let product = stripped(compile(URI, SOURCE, &cancel), &cancel);
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(product, &cancel)
        .unwrap();
    let delayed = program
        .bind_async::<(FutureRoot<i32>, bool), i32>("delayed")
        .unwrap();
    (program, delayed)
}

#[test]
fn detached_completion_wakes_waiting_host_without_running_script() {
    let cancel = CancellationToken::default();
    let (program, delayed) = delayed_program();
    let mut runtime = program.runtime(RuntimeLimits::default());
    let (pending, complete) = runtime.pending::<i32>().unwrap();
    let cold = runtime
        .create_future(delayed, (&pending, false), &cancel)
        .unwrap();
    drop(pending);
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    let mut sibling = program.runtime(RuntimeLimits::default());
    let foreign = sibling.task_scope();
    assert!(matches!(
        foreign.spawn(&mut runtime, &cold),
        Err(error) if matches!(error.fault, Fault::InvalidEntry)
    ));
    let scope = runtime.task_scope();
    let task = scope.spawn(&mut runtime, &cold).unwrap();
    assert!(matches!(
        scope.close(&mut sibling),
        Err(error) if matches!(error.fault, Fault::InvalidEntry)
    ));
    assert!(matches!(
        scope.spawn(&mut runtime, &cold),
        Err(error) if matches!(error.fault, Fault::InvalidEntry)
    ));
    drop(cold);
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Waiting);

    let armed = Arc::new(WakeCount::default());
    runtime.set_task_waker(Waker::from(armed.clone()));
    assert_eq!(armed.0.load(Ordering::Relaxed), 0);
    thread::spawn(move || {
        assert!(complete.complete(5).unwrap());
        assert!(!complete.complete(9).unwrap());
    })
    .join()
    .unwrap();
    assert_eq!(armed.0.load(Ordering::Relaxed), 1);
    assert!(task.outcome().is_none());

    // Registration after the producer has signaled but before dispatch still
    // sees the durable readiness bit; there is no second completion to wake it.
    let late = Arc::new(WakeCount::default());
    runtime.set_task_waker(Waker::from(late.clone()));
    assert_eq!(late.0.load(Ordering::Relaxed), 1);
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    scope.close(&mut runtime).unwrap();
    assert_eq!(task.outcome().unwrap().result().unwrap(), 115);
}

// Replacing the previous host hint releases its last reference inside
// set_task_waker. Complete the producer at that exact point without a timer.
struct CompleteOnDrop(Completion<i32>, Arc<WakeCount>);

impl Wake for CompleteOnDrop {
    fn wake(self: Arc<Self>) {
        self.1.wake_by_ref();
    }
}

impl Drop for CompleteOnDrop {
    fn drop(&mut self) {
        assert!(self.0.complete(5).unwrap());
    }
}

#[test]
fn async_drive_releases_its_hint_and_observes_completion_during_registration() {
    let (program, delayed) = delayed_program();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (pending, producer) = actor.pending::<i32>().unwrap();
    let task = actor.submit(delayed, (&pending, false)).unwrap();
    let stale = Arc::new(WakeCount::default());
    {
        let waker = Waker::from(stale.clone());
        let mut drive = pin!(actor.drive_async());
        assert!(
            drive
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
    }
    assert_eq!(Arc::strong_count(&stale), 1);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(task.outcome().is_none());

    actor.set_task_waker(Waker::from(Arc::new(CompleteOnDrop(
        producer,
        stale.clone(),
    ))));
    let count = Arc::new(WakeCount::default());
    let waker = Waker::from(count.clone());
    let mut cx = Context::from_waker(&waker);
    let mut drive = pin!(actor.drive_async());
    assert!(drive.as_mut().poll(&mut cx).is_pending());
    assert_eq!(stale.0.load(Ordering::Relaxed), 0);
    assert_eq!(count.0.load(Ordering::Relaxed), 1);
    assert!(task.outcome().is_none());
    assert!(matches!(drive.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
    assert_eq!(task.outcome().unwrap().result().unwrap(), 115);
}

#[test]
fn async_calls_finish_or_cancel_without_retiring_a_parked_peer() {
    let (program, delayed) = delayed_program();
    let mut actor = program.runtime(RuntimeLimits::default());
    let (peer, finish_peer) = actor.pending::<i32>().unwrap();
    let sibling = actor.submit(delayed, (&peer, false)).unwrap();
    let count = Arc::new(WakeCount::default());
    let waker = Waker::from(count.clone());
    let mut cx = Context::from_waker(&waker);

    // The driver returns Waiting because of the sibling, but this call has
    // already completed. An unnecessary wake or Pending would stall its caller.
    let (ready, completed) = actor.pending::<i32>().unwrap();
    assert!(completed.complete(9).unwrap());
    {
        let mut call = pin!(actor.call_async(delayed, (&ready, false)));
        assert!(matches!(call.as_mut().poll(&mut cx), Poll::Ready(Ok(119))));
    }
    assert_eq!(count.0.load(Ordering::Relaxed), 0);
    let parked = actor.parked_location(sibling.debug_target(), 0).unwrap();

    let token = CancellationToken::default();
    let (pending, late) = actor.pending::<i32>().unwrap();
    {
        let mut call = pin!(actor.call_async_with_cancel(delayed, (&pending, false), &token));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        token.cancel();
        assert_eq!(count.0.load(Ordering::Relaxed), 1);
        let Poll::Ready(Err(error)) = call.as_mut().poll(&mut cx) else {
            panic!("cancelled call must retire at its await");
        };
        assert!(matches!(error.fault, Fault::Cancelled));
        let site = error.location.unwrap();
        assert_eq!(site.function, parked.function);
        assert_eq!(site.pc, parked.pc);
    }
    assert!(!late.complete(1).unwrap());

    let (pending, abandoned) = actor.pending::<i32>().unwrap();
    {
        let mut call = pin!(actor.call_async(delayed, (&pending, false)));
        assert!(call.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(count.0.load(Ordering::Relaxed), 1);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
    assert!(!abandoned.complete(2).unwrap());
    assert!(sibling.outcome().is_none());
    assert!(finish_peer.complete(3).unwrap());
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(sibling.outcome().unwrap().result().unwrap(), 113);
}
