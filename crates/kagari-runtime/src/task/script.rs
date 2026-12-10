use std::sync::{Arc, OnceLock};

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::Ty;

use crate::vm::{
    ExecutionError, Fault, Location,
    async_failure::{TaskCancellation, TaskFailure},
};

use super::{FutureWait, ready::TaskId};

/// Task metadata never owns a managed edge. A successful reference result
/// lives in the Task object's traced tail, not in a root held by this state.
pub(crate) struct ScriptTask {
    pub(crate) id: TaskId,
    pub(crate) output: Ty,
    pub(crate) wait: FutureWait,
    pub(crate) cancel: CancellationToken,
    pub(crate) spawn_site: Option<Arc<Location>>,
    cancellation: OnceLock<TaskCancellation>,
    outcome: OnceLock<Result<TaskResult, Arc<TaskFailure>>>,
}

#[derive(Clone, Copy)]
pub(crate) enum TaskResult {
    Unit,
    Scalar(u64),
    Ref,
}

impl ScriptTask {
    pub(crate) fn new(id: TaskId, output: Ty, spawn_site: Option<Location>) -> Self {
        Self {
            id,
            output,
            wait: FutureWait::default(),
            cancel: CancellationToken::default(),
            spawn_site: spawn_site.map(Arc::new),
            cancellation: OnceLock::new(),
            outcome: OnceLock::new(),
        }
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.outcome.get().is_some()
    }

    pub(crate) fn request_cancel(&self, cause: TaskCancellation) {
        // Publish the reason before cancellation can notify its observers.
        let _ = self.cancellation.set(cause);
        self.cancel.cancel();
    }

    pub(crate) fn outcome(&self) -> Option<Result<TaskResult, Fault>> {
        self.outcome.get().map(|result| {
            result
                .as_ref()
                .copied()
                .map_err(|error| Fault::TaskDependency(Box::new(error.for_waiter())))
        })
    }

    /// Only the owning actor publishes. Install the traced result before this
    /// call; signalling may wake parked executions or the host driver.
    pub(crate) fn publish(
        &self,
        outcome: Result<TaskResult, ExecutionError>,
        fallback: Option<TaskCancellation>,
    ) -> Option<Arc<TaskFailure>> {
        let outcome = outcome.map_err(|error| {
            let cancellation = self.cancellation.get().copied().or(fallback);
            Arc::new(TaskFailure::publish(
                error,
                self.id,
                self.spawn_site.clone(),
                cancellation,
            ))
        });
        let failure = outcome.as_ref().err().cloned();
        self.outcome.set(outcome).ok()?;
        self.wait.signal();
        failure
    }

    pub(crate) fn abandon(&self) {
        if !self.is_terminal() {
            let _ = self.publish(
                Err(Fault::Cancelled.into()),
                Some(TaskCancellation::RuntimeShutdown),
            );
        }
    }
}
