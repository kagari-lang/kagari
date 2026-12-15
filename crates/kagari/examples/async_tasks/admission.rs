//! A single actor accepts purchases while earlier requests wait for I/O.
use std::{
    sync::{
        Arc,
        mpsc::{self, TrySendError},
    },
    task::Waker,
    time::Duration,
};

use kagari::{
    DriveStatus, Executable, Program, RuntimeErrorKind, Task, advanced::CancellationToken,
};

use super::{HostResult, host::Notify, provider::FakeIo};

const MAX_IN_FLIGHT: usize = 2;

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Busy(i32),
    Finished(i32, Result<i32, RuntimeErrorKind>),
}

pub fn demonstrate(program: &Program, io: &FakeIo) -> HostResult<()> {
    let mut actor = program.actor();
    let purchase = program.bind_async::<(i32,), i32>("purchase")?;
    let mut active: Vec<(i32, Task<i32>)> = Vec::new();

    // Only notifications coalesce. Input, shutdown and task readiness each
    // have independent storage, so a full inbox cannot block a worker wake.
    let (notify, ready) = mpsc::sync_channel(1);
    let wake = Waker::from(Arc::new(Notify(notify)));
    let shutdown = CancellationToken::default();
    let _subscription = shutdown.subscribe(wake.clone());
    let (send, inbox) = mpsc::sync_channel(1);
    let offer = |player| -> Result<(), TrySendError<i32>> {
        send.try_send(player)?;
        wake.wake_by_ref();
        Ok(())
    };

    // One event-loop iteration. A one-slot inbox bounds each batch to one
    // purchase. The timeout catches lost notifications in this example.
    let mut turn = || -> HostResult<Vec<Reply>> {
        ready.recv_timeout(Duration::from_secs(2))?;
        let mut replies = Vec::new();
        let stopping = shutdown.check().is_err();
        if stopping {
            for (_, task) in &active {
                task.cancel();
            }
        }
        if let Ok(player) = inbox.try_recv() {
            if stopping || active.len() == MAX_IN_FLIGHT {
                replies.push(Reply::Busy(player));
            } else {
                active.push((player, actor.submit(purchase, (player,))?));
            }
        }

        let status = actor.drive_ready()?;
        active.retain(|(player, task)| {
            let Some(outcome) = task.outcome() else {
                return true;
            };
            let result = outcome.result().map_err(|error| error.kind());
            replies.push(Reply::Finished(*player, result));
            false
        });
        while let Some(event) = actor.take_task_event() {
            eprintln!("Script task event {event:?}");
        }
        match status {
            DriveStatus::Waiting => actor.set_task_waker(wake.clone()),
            DriveStatus::Runnable => wake.wake_by_ref(),
            DriveStatus::Idle => {}
        }
        if stopping {
            assert_eq!(status, DriveStatus::Idle);
            assert!(active.is_empty());
        }
        Ok(replies)
    };

    // Play the network and workers in a fixed order between actor turns.
    offer(1)?;
    assert!(turn()?.is_empty());
    let first = io.take_request().ok_or("missing first purchase")?;
    offer(2)?;
    assert!(turn()?.is_empty());
    let second = io.take_request().ok_or("missing second purchase")?;
    assert_eq!((first.input, second.input), (1, 2));

    offer(3)?;
    assert_eq!(offer(4), Err(TrySendError::Full(4)));
    assert_eq!(turn()?, [Reply::Busy(3)]);
    assert!(io.take_request().is_none());

    assert!(second.completion.complete(20)?);
    assert_eq!(turn()?, [Reply::Finished(2, Ok(20))]);
    offer(3)?;
    assert!(turn()?.is_empty());
    let third = io.take_request().ok_or("missing retried purchase")?;
    assert_eq!(third.input, 3);
    assert!(third.completion.complete(30)?);
    assert_eq!(turn()?, [Reply::Finished(3, Ok(30))]);

    // Stop between enqueue and notification. Only shutdown wakes this turn.
    send.try_send(4)?;
    drop(send);
    shutdown.cancel();
    assert_eq!(
        turn()?,
        [
            Reply::Busy(4),
            Reply::Finished(1, Err(RuntimeErrorKind::Cancelled)),
        ]
    );
    assert!(io.take_request().is_none());
    assert!(first.cancellation.check().is_err());
    assert!(!first.completion.complete(10)?);
    Ok(())
}
