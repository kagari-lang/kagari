//! Scoped compiler workers. The caller owns the queue and publication order.

use std::{
    cell::Cell,
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{Condvar, Mutex, PoisonError},
    thread::{Builder, scope},
};

// The existing project worker bound limits concurrent compiler stacks.
const MAX_WORKERS: usize = 32;

thread_local! {
    static IN_WORKER: Cell<bool> = const { Cell::new(false) };
}

struct Worker;

impl Drop for Worker {
    fn drop(&mut self) {
        IN_WORKER.set(false);
    }
}

fn enter<T>(work: impl FnOnce() -> T) -> T {
    if IN_WORKER.get() {
        return work();
    }
    IN_WORKER.set(true);
    let _worker = Worker;
    work()
}

/// Maximum number of concurrent tasks for sizing one batch of worker scratch.
/// Actual participation can be lower when helper creation fails.
pub fn worker_count(jobs: NonZeroUsize, tasks: usize) -> usize {
    if IN_WORKER.get() || cfg!(target_family = "wasm") {
        return tasks.min(1);
    }
    jobs.get().min(tasks).min(MAX_WORKERS)
}

/// Drain up to `tasks` independent jobs with at most `jobs` workers, including
/// the caller. Returns one result per worker, caller first. No work runs for
/// zero tasks. Each worker must claim work until the shared queue is exhausted.
///
/// Nested calls, single-worker requests and wasm execute on the caller.
/// If helper creation fails, existing workers drain the same queue. The
/// queue owner must propagate cancellation and wake any waiting peers
/// on failure. All helpers are joined before return or panic propagation.
pub fn run_workers<T: Send>(
    jobs: NonZeroUsize,
    tasks: usize,
    work: impl Fn() -> T + Sync,
) -> Vec<T> {
    if tasks == 0 {
        return Vec::new();
    }
    let (first, mut rest) = with_helpers(jobs, tasks, &work, |_| work());
    rest.insert(0, first);
    rest
}

/// Keep a bounded set of helpers for a traversal driven by the caller.
/// The caller receives the number of available helpers and must release
/// any waiting helpers before it returns, including on cancellation.
pub fn with_helpers<T: Send, R>(
    jobs: NonZeroUsize,
    tasks: usize,
    work: impl Fn() -> T + Sync,
    caller: impl FnOnce(usize) -> R,
) -> (R, Vec<T>) {
    let workers = worker_count(jobs, tasks);
    if workers <= 1 {
        return (enter(|| caller(0)), Vec::new());
    }
    scope(|scope| {
        let helpers = (1..workers)
            .map_while(|_| Builder::new().spawn_scoped(scope, || enter(&work)).ok())
            .collect::<Vec<_>>();
        let first = enter(|| caller(helpers.len()));
        let mut results = Vec::with_capacity(helpers.len() + 1);
        results.extend(
            helpers
                .into_iter()
                .map(|helper| helper.join().expect("compiler worker panicked")),
        );
        (first, results)
    })
}

struct Queue<I, F, E> {
    tasks: I,
    next: usize,
    publish: F,
    error: Option<E>,
    stopped: bool,
}

/// Run independent tasks and deliver their results in input order. The first
/// error in that order stops publication. The caller discards any partial output.
/// A worker holds at most one uncommitted result and reuses its scratch state.
/// Returns the number of participating workers, including the caller.
pub fn try_for_each_ordered<I, S, T, E>(
    jobs: NonZeroUsize,
    tasks: I,
    compute: impl Fn(&mut S, I::Item) -> Result<T, E> + Sync,
    mut publish: impl FnMut(T) -> Result<(), E> + Send,
) -> Result<usize, E>
where
    I: ExactSizeIterator + Send,
    S: Default,
    E: Send,
{
    let len = tasks.len();
    if jobs == NonZeroUsize::MIN || len <= 1 || IN_WORKER.get() || cfg!(target_family = "wasm") {
        return enter(|| {
            let mut scratch = S::default();
            for task in tasks {
                publish(compute(&mut scratch, task)?)?;
            }
            Ok(usize::from(len > 0))
        });
    }
    let ready = Condvar::new();
    let queue = Mutex::new(Queue {
        tasks: tasks.enumerate(),
        next: 0,
        publish,
        error: None,
        stopped: false,
    });
    let worker = || {
        let mut scratch = S::default();
        loop {
            let (index, task) = {
                let mut q = queue.lock().unwrap();
                if q.stopped {
                    return;
                }
                let Some(next) = q.tasks.next() else { return };
                next
            };
            let result = compute(&mut scratch, task);
            let mut q = ready
                .wait_while(queue.lock().unwrap(), |q| !q.stopped && q.next != index)
                .unwrap();
            if q.stopped {
                return;
            }
            if let Err(error) = result.and_then(&mut q.publish) {
                q.error = Some(error);
                q.stopped = true;
            }
            q.next += 1;
            ready.notify_all();
        }
    };
    let workers = run_workers(jobs, len, || {
        // A panicking worker can own the next unpublished slot. Release
        // every waiter before propagating the original panic to the join.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(worker)) {
            queue.lock().unwrap_or_else(PoisonError::into_inner).stopped = true;
            ready.notify_all();
            resume_unwind(payload);
        }
    });
    queue
        .into_inner()
        .unwrap()
        .error
        .map_or(Ok(workers.len()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn earlier_error_stops_publication_before_later_results() {
        let mut committed = Vec::new();
        let later = Mutex::new(false);
        let ready = Condvar::new();
        let result = try_for_each_ordered(
            NonZeroUsize::new(4).unwrap(),
            0..8usize,
            |_: &mut (), index| match index {
                1 => {
                    // Let a later failure finish first when helpers are
                    // available. Serial fallback must still terminate.
                    if !cfg!(target_family = "wasm") {
                        drop(
                            ready
                                .wait_timeout_while(
                                    later.lock().unwrap(),
                                    Duration::from_secs(1),
                                    |seen| !*seen,
                                )
                                .unwrap(),
                        );
                    }
                    Err(index)
                }
                3 => {
                    *later.lock().unwrap() = true;
                    ready.notify_all();
                    Err(index)
                }
                _ => Ok(index),
            },
            |value| {
                committed.push(value);
                Ok(())
            },
        );
        assert_eq!(result, Err(1));
        assert_eq!(committed, [0]);
    }

    #[test]
    fn panic_releases_workers_waiting_on_unpublished_slots() {
        let failed = catch_unwind(|| {
            try_for_each_ordered(
                NonZeroUsize::new(4).unwrap(),
                0..8usize,
                |_: &mut (), index| {
                    assert_ne!(index, 0);
                    Ok::<_, ()>(index)
                },
                |_| Ok(()),
            )
        });
        assert!(failed.is_err());
        assert!(!IN_WORKER.get());
    }

    #[test]
    fn nested_work_stays_on_each_admitted_worker() {
        let jobs = NonZeroUsize::new(4).unwrap();
        let results = run_workers(jobs, 2, || run_workers(jobs, 4, || 1));
        assert!((1..=2).contains(&results.len()));
        assert!(results.iter().all(|result| result == &[1]));
    }
}
