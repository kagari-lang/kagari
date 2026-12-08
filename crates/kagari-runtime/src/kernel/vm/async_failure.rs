//! Detached, bounded provenance for a cached script Task failure.

use std::sync::Arc;

use thiserror::Error;

use crate::kernel::task::ready::TaskId;

use super::{ExecutionError, Fault, Location};

const MAX_BOUNDARIES: usize = 32;

/// A causal boundary in an asynchronous failure, ordered from the first
/// failed Task to the observer. Task numbers are scoped to one actor.
#[derive(Debug)]
pub enum AsyncBoundary {
    /// A Task that published the failure and its script admission site, if any.
    Spawn {
        task: u64,
        site: Option<Arc<Location>>,
    },
    /// A script instruction that observed a failed Task.
    Await { task: u64, site: Arc<Location> },
}

/// Why the first failed script Task was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCancellation {
    Explicit,
    ScopeClose,
    RuntimeShutdown,
}

#[derive(Debug, Error)]
#[error("{}", .original.fault)]
pub(in crate::kernel) struct TaskFailure {
    #[source]
    pub(in crate::kernel) original: Arc<ExecutionError>,
    pub(in crate::kernel) source_task: TaskId,
    pub(in crate::kernel) source_cancellation: Option<TaskCancellation>,
    observed_task: TaskId,
    pub(in crate::kernel) boundaries: Vec<Arc<AsyncBoundary>>,
    pub(in crate::kernel) omitted: usize,
}

impl TaskFailure {
    pub(in crate::kernel) fn publish(
        error: ExecutionError,
        task: TaskId,
        site: Option<Arc<Location>>,
        cancellation: Option<TaskCancellation>,
    ) -> Self {
        let mut failure = match error.fault {
            Fault::TaskDependency(failure) => *failure,
            _ => Self {
                source_cancellation: cancellation
                    .filter(|_| matches!(error.fault, Fault::Cancelled)),
                original: Arc::new(error),
                source_task: task,
                observed_task: task,
                boundaries: Vec::new(),
                omitted: 0,
            },
        };
        failure.observed_task = task;
        failure.push(|| AsyncBoundary::Spawn { task, site });
        failure
    }

    pub(in crate::kernel) fn for_waiter(&self) -> Self {
        // Cache entries never change after publication. Waiters append to
        // their own bounded list while sharing the detached inner locations.
        let mut boundaries = Vec::new();
        let mut omitted = self.omitted;
        if boundaries.try_reserve_exact(self.boundaries.len()).is_ok() {
            boundaries.extend(self.boundaries.iter().cloned());
        } else {
            omitted = omitted.saturating_add(self.boundaries.len());
        }
        Self {
            original: self.original.clone(),
            source_task: self.source_task,
            source_cancellation: self.source_cancellation,
            observed_task: self.observed_task,
            boundaries,
            omitted,
        }
    }

    pub(in crate::kernel) fn awaiting_at(&mut self, site: Location) {
        let task = self.observed_task;
        self.push(|| AsyncBoundary::Await {
            task,
            site: Arc::new(site),
        });
    }

    fn push(&mut self, boundary: impl FnOnce() -> AsyncBoundary) {
        // Preserve the nearest prefix once any boundary has been omitted.
        if self.omitted != 0
            || self.boundaries.len() == MAX_BOUNDARIES
            || self.boundaries.try_reserve(1).is_err()
        {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.boundaries.push(Arc::new(boundary()));
    }
}
