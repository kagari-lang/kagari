//! Module checks share frozen signature and constant inputs. Package groups
//! become ready on completion, independently of unrelated running checks.

mod groups;

#[cfg(test)]
mod tests;

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
    observe,
    parallel::run_workers,
};
use kagari_hir::{collections::HashMap, imports::ModuleGraph};
use kagari_source::identity::FileId;
use std::{
    collections::BTreeSet,
    mem,
    num::NonZeroUsize,
    sync::{Condvar, Mutex},
};

pub(super) struct Schedule<'a> {
    graph: &'a ModuleGraph,
    order: &'a [ModuleIdentity],
    jobs: NonZeroUsize,
}

#[derive(Default)]
struct Group {
    files: Vec<FileId>,
    pending: usize,
    consumers: BTreeSet<usize>,
    unfinished: usize,
}

impl<'a> Schedule<'a> {
    pub(super) fn new(
        graph: &'a ModuleGraph,
        order: &'a [ModuleIdentity],
        jobs: NonZeroUsize,
    ) -> Option<Self> {
        if cfg!(target_family = "wasm") || jobs.get() == 1 {
            return None;
        }
        Some(Self { graph, order, jobs })
    }

    pub(super) fn run<E: Send, T: Send>(
        self,
        inputs: HashMap<FileId, E>,
        check: impl Fn(FileId, E) -> Result<T, Cancelled> + Sync,
        cancel: &CancellationToken,
    ) -> Result<Vec<(FileId, T)>, Cancelled> {
        let _stage = observe::span("sema.schedule");
        let tasks = inputs.len();
        let groups = self.groups(&inputs, cancel)?;
        let ready = groups
            .iter()
            .enumerate()
            .filter_map(|(index, group)| (group.pending == 0).then_some(index))
            .collect::<Vec<_>>();
        observe::count("sema.initial_ready", ready.len());
        let mut state = State {
            groups,
            ready: Vec::new(),
            inputs,
            results: Vec::with_capacity(tasks),
            stopped: false,
        };
        state.admit(ready, cancel)?;
        let queue = Queue {
            state: Mutex::new(state),
            wake: Condvar::new(),
        };
        let workers = run_workers(self.jobs, tasks, || queue.drain(&check, cancel));
        observe::peak("sema.workers", workers.len());
        for worker in workers {
            worker?;
        }
        cancel.check()?;
        let state = queue.state.into_inner().unwrap();
        debug_assert_eq!(state.results.len(), tasks);
        Ok(state.results)
    }
}

struct State<E, T> {
    groups: Vec<Group>,
    ready: Vec<usize>,
    inputs: HashMap<FileId, E>,
    results: Vec<(FileId, T)>,
    stopped: bool,
}

impl<E, T> State<E, T> {
    // Empty (prechecked) groups release dependents immediately. A group
    // with work keeps every consumer blocked until its last result arrives.
    fn admit(
        &mut self,
        mut pending: Vec<usize>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        while let Some(index) = pending.pop() {
            cancel.check()?;
            let group = &mut self.groups[index];
            if !group.files.is_empty() {
                group.unfinished = group.files.len();
                observe::count("sema.ready", group.unfinished);
                self.ready.push(index);
                continue;
            }
            for consumer in mem::take(&mut group.consumers) {
                cancel.check()?;
                let remaining = &mut self.groups[consumer].pending;
                *remaining -= 1;
                if *remaining == 0 {
                    pending.push(consumer);
                }
            }
        }
        Ok(())
    }

    fn claim(&mut self) -> Option<(usize, FileId, E)> {
        let index = *self.ready.last()?;
        let files = &mut self.groups[index].files;
        let file = files.pop().expect("ready group");
        if files.is_empty() {
            self.ready.pop();
        }
        let input = self.inputs.remove(&file).expect("prepared module");
        Some((index, file, input))
    }
}

struct Queue<E, T> {
    state: Mutex<State<E, T>>,
    wake: Condvar,
}

// A check may fail or unwind outside the queue lock. No waiter may rely
// on a missing result or on a worker that has already left.
struct StopOnFailure<'a, E, T>(Option<&'a Queue<E, T>>);

impl<E, T> Drop for StopOnFailure<'_, E, T> {
    fn drop(&mut self) {
        if let Some(queue) = self.0 {
            queue
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopped = true;
            queue.wake.notify_all();
        }
    }
}

impl<E, T> Queue<E, T> {
    fn drain(
        &self,
        check: &impl Fn(FileId, E) -> Result<T, Cancelled>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let _worker = observe::span("sema.worker");
        let mut failure = StopOnFailure(Some(self));
        loop {
            let (index, file, input) = {
                let _queue = observe::span("sema.queue");
                let mut state = self.state.lock().unwrap();
                loop {
                    cancel.check()?;
                    if state.stopped {
                        return Err(Cancelled);
                    }
                    if let Some(task) = state.claim() {
                        break task;
                    }
                    if state.inputs.is_empty() {
                        failure.0 = None;
                        return Ok(());
                    }
                    let _idle = observe::span("sema.wait");
                    state = self.wake.wait(state).unwrap();
                }
            };
            let result = check(file, input)?;
            let mut state = self.state.lock().unwrap();
            state.results.push((file, result));
            let group = &mut state.groups[index];
            group.unfinished -= 1;
            if group.unfinished == 0 {
                state.admit(vec![index], cancel)?;
                self.wake.notify_all();
            }
        }
    }
}
