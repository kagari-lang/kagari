//! Schedule only packages reached by the resolved import graph. Signatures
//! and shared constant prerequisites have already been prepared for the batch.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId},
    observe,
};
use kagari_hir::{collections::HashMap, imports::ModuleGraph};
use kagari_source::identity::FileId;
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    num::NonZeroUsize,
    sync::Mutex,
    thread::{Builder, scope},
};

#[cfg(test)]
mod tests;

// Limit simultaneous compiler stacks even for an unconstrained caller.
const MAX_WORKERS: usize = 32;

pub(super) struct Schedule<'a> {
    graph: &'a ModuleGraph,
    order: &'a [ModuleIdentity],
    jobs: usize,
}

#[derive(Default)]
struct Package<'a> {
    files: Vec<FileId>,
    pending: usize,
    consumers: BTreeSet<&'a PackageId>,
}

impl<'a> Schedule<'a> {
    pub(super) fn new(
        graph: &'a ModuleGraph,
        order: &'a [ModuleIdentity],
        jobs: NonZeroUsize,
    ) -> Option<Self> {
        if cfg!(target_family = "wasm")
            || jobs.get() == 1
            || order.first()?.package() == order.last()?.package()
        {
            return None;
        }
        Some(Self {
            graph,
            order,
            jobs: jobs.get().min(MAX_WORKERS),
        })
    }

    // Collapse same-package hub cycles, duplicate edges and re-exports before
    // computing readiness. Include already checked files in the topology so
    // prechecking one module cannot make its siblings lose a prerequisite.
    fn packages(
        &self,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<&PackageId, Package<'_>>, Cancelled> {
        let mut packages = BTreeMap::<_, Package>::new();
        for identity in self.order {
            cancel.check()?;
            let package = identity.package();
            let node = self.graph.node(identity).expect("reachable module");
            packages.entry(package).or_default().files.push(node.file);
            for dependency in node.dependencies() {
                cancel.check()?;
                let supplier = dependency.package();
                if supplier != package
                    && packages
                        .entry(supplier)
                        .or_default()
                        .consumers
                        .insert(package)
                {
                    packages.get_mut(package).unwrap().pending += 1;
                }
            }
        }
        Ok(packages)
    }

    pub(super) fn run<E: Send, T: Send>(
        self,
        mut inputs: HashMap<FileId, E>,
        check: impl Fn(FileId, E) -> Result<T, Cancelled> + Sync,
        cancel: &CancellationToken,
    ) -> Result<Vec<(FileId, T)>, Cancelled> {
        let _stage = observe::span("sema.schedule");
        let mut packages = self.packages(cancel)?;
        observe::count("sema.packages", packages.len());
        let mut ready = packages
            .iter()
            .filter_map(|(&id, package)| (package.pending == 0).then_some(id))
            .collect::<BTreeSet<_>>();
        if observe::enabled() {
            observe::count("sema.initial_ready", ready.len());
            for (id, package) in &packages {
                observe::count("sema.edges", package.pending);
                observe::peak("sema.largest_package", package.files.len());
                // Each reciprocal dependency contributes two directed edges.
                for consumer in &package.consumers {
                    if packages[consumer].consumers.contains(id) {
                        observe::count("sema.reciprocal_edges", 1);
                    }
                }
            }
        }
        let mut results = Vec::with_capacity(inputs.len());
        while !inputs.is_empty() {
            cancel.check()?;
            // Cyclic inter-package visibility is legal in explicit source
            // snapshots. All signatures are known, so preserve serial checking
            // for a residual cycle and any packages waiting on it.
            if ready.is_empty() {
                observe::count("sema.serial_residual", inputs.len());
                observe::count("sema.blocked_packages", packages.len());
                let _residual = observe::span("sema.residual");
                for identity in self.order {
                    cancel.check()?;
                    let file = self.graph.node(identity).expect("reachable module").file;
                    if let Some(input) = inputs.remove(&file) {
                        results.push((file, check(file, input)?));
                    }
                }
                break;
            }
            let mut wave = Vec::new();
            for id in mem::take(&mut ready) {
                cancel.check()?;
                let package = packages.remove(id).expect("ready package");
                let mut batch = Vec::new();
                for file in package.files {
                    cancel.check()?;
                    if let Some(input) = inputs.remove(&file) {
                        batch.push((file, input));
                    }
                }
                if !batch.is_empty() {
                    wave.push(batch);
                }
                for consumer in package.consumers {
                    cancel.check()?;
                    let remaining = &mut packages
                        .get_mut(consumer)
                        .expect("waiting consumer")
                        .pending;
                    *remaining -= 1;
                    if *remaining == 0 {
                        ready.insert(consumer);
                    }
                }
            }
            run_wave(wave, self.jobs, &check, cancel, &mut results)?;
        }
        debug_assert!(inputs.is_empty());
        Ok(results)
    }
}

fn run_wave<E: Send, T: Send>(
    wave: Vec<Vec<(FileId, E)>>,
    jobs: usize,
    check: &(impl Fn(FileId, E) -> Result<T, Cancelled> + Sync),
    cancel: &CancellationToken,
    results: &mut Vec<(FileId, T)>,
) -> Result<(), Cancelled> {
    let _wave = observe::span(if wave.len() > 1 {
        "sema.parallel_wave"
    } else {
        "sema.serial_wave"
    });
    observe::count("sema.ready", wave.len());
    observe::peak("sema.max_ready", wave.len());
    let workers = wave.len().min(jobs);
    if workers <= 1 {
        observe::peak("sema.workers", workers);
        let _task = (workers == 1).then(|| observe::span("sema.serial_task"));
        for (file, input) in wave.into_iter().flatten() {
            cancel.check()?;
            results.push((file, check(file, input)?));
        }
        return Ok(());
    }
    let queue = Mutex::new(wave.into_iter());
    let work = || {
        let _worker = observe::span("sema.worker");
        let mut completed = Vec::new();
        loop {
            cancel.check()?;
            let next = {
                let _queue = observe::span("sema.queue");
                queue.lock().unwrap().next()
            };
            let Some(batch) = next else {
                return Ok::<_, Cancelled>(completed);
            };
            let _task = observe::span("sema.parallel_task");
            for (file, input) in batch {
                cancel.check()?;
                completed.push((file, check(file, input)?));
            }
        }
    };
    scope(|scope| {
        // If thread creation is unavailable, the caller drains the same queue.
        let helpers = (1..workers)
            .map_while(|_| Builder::new().spawn_scoped(scope, work).ok())
            .collect::<Vec<_>>();
        observe::peak("sema.workers", helpers.len() + 1);
        results.extend(work()?);
        let _stage = observe::span("sema.join");
        for helper in helpers {
            results.extend(helper.join().expect("package worker panicked")?);
        }
        Ok(())
    })
}
