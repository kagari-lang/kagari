//! Future-based driving over the actor's existing ready queue.

use std::{
    future::poll_fn,
    task::{Context, Poll},
};

use kagari_base::cancellation::CancellationToken;

use crate::{
    api::program::{AsyncFunc, inherent::AsyncStructMethod},
    vm::{
        ExecutionError, Fault,
        driver::{DriveStatus, TaskHandle},
    },
};

use super::{
    Runtime, Task,
    conversion::{CallParameters, CallResult},
    reflection::StructRoot,
};

impl Runtime {
    /// Submit once and drive this actor until the requested invocation finishes.
    /// Other tasks may still be waiting when this returns. Dropping the pending
    /// call requests cancellation; the next drive retires its continuation.
    pub async fn call_async<A: CallParameters, R: CallResult>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<R, ExecutionError> {
        let task = self.submit(function, inputs)?;
        self.await_call(task, &CancellationToken::default()).await
    }

    /// Keep cancellation connected to the admitted task, including while parked.
    /// A cancellation wake requests a drive; retirement and result conversion
    /// still run on the actor.
    pub async fn call_async_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let task = self.submit_with_cancel(function, inputs, cancel)?;
        let _forward = task.handle.forward_cancellation(cancel);
        self.await_call(task, cancel).await
    }

    /// Admit a bound Script method and drive its Future to completion.
    pub async fn call_async_method<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &AsyncStructMethod<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<R, ExecutionError> {
        let task = self.submit_async_method(receiver, method, inputs)?;
        self.await_call(task, &CancellationToken::default()).await
    }

    /// Forward cancellation through admission, suspension and result conversion.
    pub async fn call_async_method_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &AsyncStructMethod<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let task = self.submit_async_method_with_cancel(receiver, method, inputs, cancel)?;
        let _forward = task.handle.forward_cancellation(cancel);
        self.await_call(task, cancel).await
    }

    async fn await_call<R: CallResult>(
        &mut self,
        task: Task<R>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let mut drive = Drive::new(self, Some(&task.handle));
        poll_fn(|cx| {
            let status = drive.actor.drive_ready();
            if let Some(outcome) = task.outcome() {
                return Poll::Ready(drive.actor.read_outcome_with_cancel(&outcome, cancel));
            }
            // An admitted invocation cannot disappear from an idle driver
            // without first publishing its outcome.
            drive
                .schedule(status?, cx)
                .map(|()| Err(Fault::InvalidEntry.into()))
        })
        .await
    }

    /// Drain ready work and wait for parked tasks until the actor is idle.
    /// Dropping this wait leaves all admitted tasks under their existing owners.
    pub async fn drive_async(&mut self) -> Result<(), ExecutionError> {
        let mut drive = Drive::new(self, None);
        poll_fn(|cx| {
            let status = drive.actor.drive_ready()?;
            drive.schedule(status, cx).map(Ok)
        })
        .await
    }
}

// The exclusive borrow protects this future's one-shot wake slot. A manual
// driver may already have installed a hint before we first reach Waiting.
struct Drive<'a> {
    actor: &'a mut Runtime,
    owned: Option<&'a TaskHandle>,
    armed: bool,
}

impl<'a> Drive<'a> {
    fn new(actor: &'a mut Runtime, owned: Option<&'a TaskHandle>) -> Self {
        Self {
            actor,
            owned,
            armed: false,
        }
    }

    fn schedule(&mut self, status: DriveStatus, cx: &Context<'_>) -> Poll<()> {
        match status {
            DriveStatus::Idle => return Poll::Ready(()),
            DriveStatus::Runnable => cx.waker().wake_by_ref(),
            DriveStatus::Waiting => {
                self.armed = true;
                self.actor.set_task_waker(cx.waker().clone());
            }
        }
        Poll::Pending
    }
}

impl Drop for Drive<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.actor.vm.clear_task_waker();
        }
        if let Some(task) = self.owned {
            task.cancel();
        }
    }
}
