//! Scoped compiler workers. The caller owns the queue and publication order.

use std::{
    cell::Cell,
    num::NonZeroUsize,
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

fn enter<T>(work: &impl Fn() -> T) -> T {
    IN_WORKER.set(true);
    let _worker = Worker;
    work()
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
    if IN_WORKER.get() {
        return vec![work()];
    }
    let workers = jobs.get().min(tasks).min(MAX_WORKERS);
    if workers == 1 || cfg!(target_family = "wasm") {
        return vec![enter(&work)];
    }
    scope(|scope| {
        let helpers = (1..workers)
            .map_while(|_| Builder::new().spawn_scoped(scope, || enter(&work)).ok())
            .collect::<Vec<_>>();
        let mut results = Vec::with_capacity(helpers.len() + 1);
        results.push(enter(&work));
        for helper in helpers {
            results.push(helper.join().expect("compiler worker panicked"));
        }
        results
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_work_stays_on_each_admitted_worker() {
        let jobs = NonZeroUsize::new(4).unwrap();
        let results = run_workers(jobs, 2, || run_workers(jobs, 4, || 1));
        assert!((1..=2).contains(&results.len()));
        assert!(results.iter().all(|result| result == &[1]));
    }
}
