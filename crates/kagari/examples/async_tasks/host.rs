//! Drive the stripped executable using only the installed providers and runtime.
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender},
    },
    task::{Wake, Waker},
    time::Duration,
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::artifact::CompactArtifact;
use kagari_runtime::{
    compact::{DriveStatus, HostError, Runtime, TaskScopeRoot},
    error::RuntimeErrorKind,
};

use super::{
    HostResult,
    provider::{self, FakeIo},
};

struct Notify(SyncSender<()>);

impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        // Capacity one coalesces notifications until the actor drives again.
        let _ = self.0.try_send(());
    }
}

fn turn(runtime: &mut Runtime, io: &FakeIo, ready: &Receiver<()>) -> HostResult<DriveStatus> {
    ready.recv_timeout(Duration::from_secs(2))?;
    // Runnable work needs another turn without waiting for an external event.
    for _ in 0..32 {
        let status = io.drive(|| runtime.drive_bounded(32))?;
        if status != DriveStatus::Runnable {
            return Ok(status);
        }
    }
    Err("demo exceeded the work allowed per event".into())
}

pub fn run_artifact(bytes: &[u8], cancel: &CancellationToken) -> HostResult<()> {
    let (product, source) = CompactArtifact::from_bytes(bytes, cancel)?.into_parts();
    assert!(source.is_none());
    let program = provider::engine(cancel)?.link(product, cancel)?;
    let mut runtime = program.runtime(Default::default());
    let io = FakeIo::default();
    let (send, ready) = mpsc::sync_channel(1);
    let wake = Waker::from(Arc::new(Notify(send)));
    let scope = runtime.task_scope();
    let scope_handle = scope.handle(&mut runtime)?;
    let make = program.bind_struct::<()>("job", "Job", &[])?;
    let handle = program.bind::<(TaskScopeRoot,), bool>("handle")?;
    let observed = program.bind_async::<(TaskScopeRoot,), i32>("handle_observed")?;
    let ping = program.bind::<(), i32>("ping")?;
    let job = runtime.call_struct(&make, (), cancel)?;

    assert!(runtime.call(handle, (&scope_handle,), cancel)?);
    assert!(
        io.take_request().is_none(),
        "admission runs no Native producer"
    );
    runtime.set_task_waker(wake.clone());
    assert_eq!(turn(&mut runtime, &io, &ready)?, DriveStatus::Waiting);
    for (service, input, reply) in [
        ("demo::rpc", 1, 10),
        ("demo::database", 10, 100),
        ("demo::rpc", 2, 20),
        ("demo::database", 20, 200),
    ] {
        let request = io.take_request().ok_or("missing fake request")?;
        assert_eq!((request.service, request.input), (service, input));
        assert_eq!(runtime.call(ping, (), cancel)?, 42);
        runtime.set_task_waker(wake.clone());
        assert!(request.completion.complete(reply)?);
        assert!(!request.completion.complete(-1)?);
        assert!(request.cancellation.check().is_ok());
        assert!(
            io.take_request().is_none(),
            "readiness alone does not resume script"
        );
        let status = turn(&mut runtime, &io, &ready)?;
        assert_eq!(
            status,
            if reply == 200 {
                DriveStatus::Idle
            } else {
                DriveStatus::Waiting
            }
        );
    }
    assert_eq!(
        runtime.reflect_get_field::<i32>(&job, "total", cancel)?,
        300
    );
    println!("Task completed with 300 after two RPC/database pairs");

    let task = runtime.submit(observed, (&scope_handle,), cancel)?;
    runtime.set_task_waker(wake.clone());
    assert_eq!(turn(&mut runtime, &io, &ready)?, DriveStatus::Waiting);
    let late = io.take_request().ok_or("missing cancellable request")?;
    runtime.set_task_waker(wake.clone());
    scope.close(&mut runtime)?;
    assert_eq!(turn(&mut runtime, &io, &ready)?, DriveStatus::Idle);
    let outcome = task.outcome().ok_or("missing cancelled task outcome")?;
    assert_eq!(
        outcome.result().unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    assert!(late.cancellation.check().is_err());
    assert!(!late.completion.complete(999)?);
    assert!(cancel.check().is_ok());
    assert!(!runtime.call(handle, (&scope_handle,), cancel)?);
    assert_eq!(
        runtime.reflect_get_field::<i32>(&job, "total", cancel)?,
        300
    );
    assert_eq!(runtime.call(ping, (), cancel)?, 42);
    println!("Task cancelled by scope close; late reply rejected");

    let scope = runtime.task_scope();
    let scope_handle = scope.handle(&mut runtime)?;
    let task = runtime.submit(observed, (&scope_handle,), cancel)?;
    runtime.set_task_waker(wake.clone());
    assert_eq!(turn(&mut runtime, &io, &ready)?, DriveStatus::Waiting);
    let failed = io.take_request().ok_or("missing failing request")?;
    runtime.set_task_waker(wake);
    assert!(failed.completion.fail(HostError::new("RPC disconnected")));
    assert!(!failed.completion.complete(5)?);
    assert!(task.outcome().is_none());
    assert_eq!(turn(&mut runtime, &io, &ready)?, DriveStatus::Idle);
    let outcome = task.outcome().ok_or("missing host failure")?;
    let error = outcome.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("RPC disconnected"));
    assert!(error.location().is_some());
    assert_eq!(
        runtime.reflect_get_field::<i32>(&job, "total", cancel)?,
        300
    );
    scope.close(&mut runtime)?;
    Ok(())
}
