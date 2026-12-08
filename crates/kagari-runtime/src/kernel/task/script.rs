use std::sync::{Arc, OnceLock};

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::Ty;

use crate::kernel::vm::{ExecutionError, Fault};

use super::{FutureWait, ready::TaskId};

/// Task metadata never owns a managed edge. A successful reference result
/// lives in the Task object's traced tail, not in a root held by this state.
pub(in crate::kernel) struct ScriptTask {
    pub(in crate::kernel) id: TaskId,
    pub(in crate::kernel) output: Ty,
    pub(in crate::kernel) wait: FutureWait,
    pub(in crate::kernel) cancel: CancellationToken,
    outcome: OnceLock<Result<TaskResult, Arc<ExecutionError>>>,
}

#[derive(Clone, Copy)]
pub(in crate::kernel) enum TaskResult {
    Unit,
    Scalar(u64),
    Ref,
}

impl ScriptTask {
    pub(in crate::kernel) fn new(id: TaskId, output: Ty) -> Self {
        Self {
            id,
            output,
            wait: FutureWait::default(),
            cancel: CancellationToken::default(),
            outcome: OnceLock::new(),
        }
    }

    pub(in crate::kernel) fn is_terminal(&self) -> bool {
        self.outcome.get().is_some()
    }

    pub(in crate::kernel) fn outcome(&self) -> Option<Result<TaskResult, Fault>> {
        self.outcome.get().map(|result| {
            result
                .as_ref()
                .copied()
                .map_err(|error| Fault::TaskDependency(error.clone()))
        })
    }

    /// Only the owning actor publishes. Install the traced result before this
    /// call; signalling may wake parked executions or the host driver.
    pub(in crate::kernel) fn publish(&self, outcome: Result<TaskResult, ExecutionError>) {
        let outcome = outcome.map_err(|error| match error.fault {
            // Reuse the original failure; forwarding through many tasks must
            // not build a recursively owned chain of identical terminal errors.
            Fault::TaskDependency(cause) => cause,
            _ => Arc::new(error),
        });
        if self.outcome.set(outcome).is_ok() {
            self.wait.signal();
        }
    }

    pub(in crate::kernel) fn abandon(&self) {
        if !self.is_terminal() {
            self.publish(Err(Fault::Cancelled.into()));
        }
    }
}
