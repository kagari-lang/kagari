//! Every selected file already owns its prepared imports and constants.
//! Checks never read the staged body of another file in this batch.

#[cfg(test)]
mod tests;

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
    parallel::run_workers,
};
use kagari_hir::collections::HashMap;
use kagari_source::identity::FileId;
use std::{num::NonZeroUsize, sync::Mutex};

pub(super) fn run<E: Send, T: Send>(
    jobs: NonZeroUsize,
    inputs: HashMap<FileId, E>,
    check: impl Fn(FileId, E) -> Result<T, Cancelled> + Sync,
    cancel: &CancellationToken,
) -> Result<Vec<(FileId, T)>, Cancelled> {
    let tasks = inputs.len();
    let mut completed = Vec::with_capacity(tasks);
    if jobs == NonZeroUsize::MIN || tasks <= 1 || cfg!(target_family = "wasm") {
        for (file, input) in inputs {
            cancel.check()?;
            completed.push((file, check(file, input)?));
        }
        return Ok(completed);
    }

    // Results stay private until the join. Only cancellation can fail a
    // task. Diagnostics are read later in the program's reachable order.
    let queue = Mutex::new(inputs.into_iter());
    let staged = Mutex::new(completed);
    let workers = run_workers(jobs, tasks, || {
        let _worker = observe::span("sema.worker");
        loop {
            cancel.check()?;
            let Some((file, input)) = queue.lock().unwrap().next() else {
                return Ok::<_, Cancelled>(());
            };
            let result = check(file, input)?;
            staged.lock().unwrap().push((file, result));
        }
    });
    observe::peak("sema.workers", workers.len());
    for worker in workers {
        worker?;
    }
    cancel.check()?;
    Ok(staged.into_inner().unwrap())
}
