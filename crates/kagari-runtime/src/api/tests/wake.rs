use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Wake, Waker},
    thread,
};

use kagari_base::cancellation::CancellationToken;

use crate::{
    api::value::FutureRoot,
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

#[test]
fn detached_completion_wakes_waiting_host_without_running_script() {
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
    let mut runtime = program.runtime(RuntimeLimits::default());
    let (pending, complete) = runtime.pending_scalar::<i32>().unwrap();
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
