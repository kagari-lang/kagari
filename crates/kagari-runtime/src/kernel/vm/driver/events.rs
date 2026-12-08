//! Detached diagnostics produced after a managed script Task retires.

use std::{collections::VecDeque, mem, sync::Arc};

use crate::kernel::vm::{
    ExecutionError, Location,
    async_failure::{AsyncBoundary, TaskCancellation, TaskFailure},
};

use super::{TaskOrigin, Vm};

const MAX_FAILURE_EVENTS: usize = 256;

/// A bounded stream of managed Task failures. Overflow is reported after the
/// buffered events, independently of Task outcomes and admission capacity.
#[derive(Debug)]
pub enum TaskEvent {
    Failed(TaskFailureEvent),
    Suppressed { count: u64 },
}

/// A retired script Task's detached failure. It cannot retain the Task's
/// result, heap, scope owner, or executable image.
#[derive(Debug)]
pub struct TaskFailureEvent {
    /// Task number within its owning actor.
    pub task: u64,
    /// Owning scope number within the same actor.
    pub scope: u64,
    /// Selected callable of the admitted Future, if it has one.
    pub origin: Option<TaskOrigin>,
    /// Exact script spawn instruction, if this Task was spawned by script.
    pub site: Option<Arc<Location>>,
    pub(super) failure: Arc<TaskFailure>,
}

impl TaskFailureEvent {
    /// The original error, even when the reported Task was a later dependent.
    pub fn error(&self) -> &ExecutionError {
        &self.failure.original
    }

    /// The first failed Task in the dependency chain.
    pub fn source_task(&self) -> u64 {
        self.failure.source_task
    }

    /// Why the original Task was cancelled, if the actor recorded a reason.
    pub fn source_cancellation(&self) -> Option<TaskCancellation> {
        self.failure.source_cancellation
    }

    /// The bounded causal prefix owned by the reported Task.
    pub fn async_boundaries(&self) -> impl ExactSizeIterator<Item = &AsyncBoundary> {
        self.failure.boundaries.iter().map(AsRef::as_ref)
    }

    /// Causal sites omitted beyond the bounded prefix.
    pub fn omitted_async_boundaries(&self) -> usize {
        self.failure.omitted
    }
}

#[derive(Default)]
pub(super) struct TaskEvents {
    failures: VecDeque<TaskFailureEvent>,
    suppressed: u64,
}

impl TaskEvents {
    pub(super) fn push(&mut self, event: TaskFailureEvent) {
        if self.failures.len() == MAX_FAILURE_EVENTS || self.failures.try_reserve(1).is_err() {
            self.suppressed = self.suppressed.saturating_add(1);
            return;
        }
        self.failures.push_back(event);
    }

    fn take(&mut self) -> Option<TaskEvent> {
        if let Some(failure) = self.failures.pop_front() {
            return Some(TaskEvent::Failed(failure));
        }
        let count = mem::take(&mut self.suppressed);
        (count != 0).then_some(TaskEvent::Suppressed { count })
    }
}

impl Vm {
    pub(in crate::kernel) fn take_task_event(&mut self) -> Option<TaskEvent> {
        self.tasks.as_mut()?.events.take()
    }
}
