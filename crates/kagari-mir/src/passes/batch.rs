//! Function passes mutate disjoint bodies. The linker sees only freshly
//! verified modules in input order, including on the first error.

use super::{
    Layouts, OptLevel, OptimizationInput, PassStatistics, Work, check_cancel, optimize_function,
};
use crate::verify::{MirVerificationError, VerifiedMirModule, verify_with_declarations};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
    parallel::{run_workers, try_for_each_ordered},
};
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    collections::HashSet,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};

impl OptimizationInput {
    pub(crate) fn run_all(
        mut inputs: Vec<Self>,
        overflow: OverflowPolicy,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
        output: &mut Vec<VerifiedMirModule>,
    ) -> Result<Vec<HashSet<DefinitionId>>, (ModuleIdentity, MirVerificationError)> {
        let mut declared = Vec::with_capacity(inputs.len());
        let serial = jobs == NonZeroUsize::MIN || cfg!(target_family = "wasm");
        // Developer tracing keeps mutable, ordered per-module diagnostics.
        #[cfg(debug_assertions)]
        let serial = serial || inputs.iter().any(|input| input.trace.is_some());
        if serial {
            for input in inputs {
                let identity = input.raw.identity.clone();
                let level = input.level;
                let result = input
                    .run(overflow, cancel, |raw, cancel| {
                        let (module, ids) = verify_with_declarations(raw, level, cancel)?;
                        declared.push(ids);
                        Ok(module)
                    })
                    .map_err(|error| (identity, error))?;
                output.push(result.module);
            }
            return Ok(declared);
        }

        let failure = transform(&mut inputs, overflow, jobs, cancel);
        // A verification error in an earlier module precedes a pass error
        // in a later one. Never verify a partially transformed module.
        let failure = failure.map(|(index, error)| {
            let identity = inputs[index].raw.identity.clone();
            inputs.truncate(index);
            (identity, error)
        });
        let workers = try_for_each_ordered(
            jobs,
            inputs.into_iter(),
            |_: &mut (), input| {
                let _stage = observe::span("mir.recheck");
                let identity = input.raw.identity.clone();
                verify_with_declarations(input.raw, input.level, cancel)
                    .map_err(|error| (identity, error))
            },
            |(module, ids)| {
                output.push(module);
                declared.push(ids);
                Ok(())
            },
        )?;
        observe::peak("mir.recheck_workers", workers);
        failure.map_or(Ok(declared), Err)
    }
}

fn transform(
    inputs: &mut [OptimizationInput],
    overflow: OverflowPolicy,
    jobs: NonZeroUsize,
    cancel: &CancellationToken,
) -> Option<(usize, MirVerificationError)> {
    let _stage = observe::span("mir.optimize");
    let count = inputs.iter().map(|m| m.raw.functions.len()).sum();
    observe::count("mir.optimized_functions", count);
    let work = |release| Work {
        overflow,
        release,
        cancel,
        #[cfg(debug_assertions)]
        trace: None,
    };
    // Build one borrowed layout index when the queue reaches a module.
    // Only the cursor and active workers can keep an index alive.
    let tasks = inputs.iter_mut().enumerate().flat_map(|(module, input)| {
        let raw = &mut input.raw;
        let release = input.level == OptLevel::Release;
        let layouts = if release {
            Layouts::new(&raw.structures, &raw.enumerations, &mut work(release))
        } else {
            Ok(Layouts::default())
        }
        .map(Arc::new);
        raw.functions
            .iter_mut()
            .enumerate()
            .map(move |(index, function)| (module, index, function, release, layouts.clone()))
    });
    let queue = Mutex::new(Some(tasks));
    let workers = run_workers(jobs, count, || {
        loop {
            let (module, index, function, release, layouts) =
                queue.lock().unwrap().as_mut()?.next()?;
            let result = layouts.and_then(|layouts| {
                check_cancel(cancel)?;
                optimize_function(
                    function,
                    &layouts,
                    &mut PassStatistics::default(),
                    &mut work(release),
                )
            });
            if let Err(error) = result {
                // Every earlier function has already been claimed. Let those
                // workers finish, and retain at most one failure per worker.
                queue.lock().unwrap().take();
                return Some(((module, index), error));
            }
        }
    });
    observe::peak("mir.workers", workers.len());
    workers
        .into_iter()
        .flatten()
        .min_by_key(|(position, _)| *position)
        .map(|((module, _), error)| (module, error))
}
