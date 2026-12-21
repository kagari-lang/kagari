//! Bounded scalar simplification and dead pure-operation cleanup.
//!
//! These passes preserve effect order and source provenance. Dead operations and
//! their parallel span/scope entries are deleted only when that does not lose an
//! observation. Fresh verification rebuilds logical offsets, roots, safepoints
//! and debug facts. Optional transforms decline locally when their
//! placement or duplication bounds would be exceeded.
//!
//! With debug assertions, set `KAGARI_DEV_MIR` to an exact MIR function name
//! for before/after MIR, CFG and pass diagnostics on stderr. Use `kg inspect`
//! on the resulting artifact for physical instructions and slot counts.
#[cfg(debug_assertions)]
use self::diagnostics::Trace;
use self::memory::Layouts;
use crate::{
    function::{MirFunction, MirModule},
    verify::{MirVerificationError, MirVerificationErrorKind, VerifiedMirModule, verify_mir},
};
use kagari_base::{cancellation::CancellationToken, observe, parallel::try_for_each_ordered};
use kagari_types::arithmetic::OverflowPolicy;
#[cfg(debug_assertions)]
use std::time::Instant;
use std::{num::NonZeroUsize, slice};

mod cfg;
#[cfg(test)]
mod cleanup_tests;
mod compaction;
mod constants;
mod copies;
mod cse;
mod dead;
#[cfg(debug_assertions)]
mod diagnostics;
mod licm;
mod memory;
mod promotion;
mod rotation;
mod scalar;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OptLevel {
    None,
    Debug,
    #[default]
    Release,
}

#[derive(Debug, Clone, Default)]
pub struct PassOptions {
    pub level: OptLevel,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PassStatistics {
    pub constants_folded: usize,
    pub branches_simplified: usize,
    pub dead_operations_removed: usize,
    pub copies_removed: usize,
    pub constants_reused: usize,
}

#[derive(Debug)]
pub struct PassResult {
    pub module: VerifiedMirModule,
    pub statistics: PassStatistics,
}

/// Use the enclosing program's arithmetic policy for a standalone module.
/// Consume the old seal. Intermediate edits cannot be passed to a backend, and
/// successful results contain fresh verification, liveness, roots and debug facts.
/// Cancellation or resource exhaustion returns no partially transformed module.
pub fn optimize(
    module: VerifiedMirModule,
    overflow: OverflowPolicy,
    options: &PassOptions,
    cancel: &CancellationToken,
) -> Result<PassResult, MirVerificationError> {
    optimize_with(module, overflow, options, cancel, verify_mir)
}

pub(crate) fn optimize_with(
    module: VerifiedMirModule,
    overflow: OverflowPolicy,
    options: &PassOptions,
    cancel: &CancellationToken,
    verify: impl FnOnce(
        MirModule,
        &CancellationToken,
    ) -> Result<VerifiedMirModule, MirVerificationError>,
) -> Result<PassResult, MirVerificationError> {
    if options.level == OptLevel::None {
        check_cancel(cancel)?;
        return Ok(PassResult {
            module,
            statistics: PassStatistics::default(),
        });
    }
    OptimizationInput::new(module, options).run(overflow, NonZeroUsize::MIN, cancel, verify)
}

/// Already checked, but no longer a backend input. The optimizer consumes
/// only the instructions. Final verification computes fresh point facts.
pub(crate) struct OptimizationInput {
    raw: MirModule,
    release: bool,
    #[cfg(debug_assertions)]
    trace: Option<Trace>,
}

impl OptimizationInput {
    pub(crate) fn new(module: VerifiedMirModule, options: &PassOptions) -> Self {
        Self {
            #[cfg(debug_assertions)]
            trace: Trace::begin(&module, options),
            raw: module.into_unverified(),
            release: options.level == OptLevel::Release,
        }
    }

    pub(crate) fn module(&self) -> &MirModule {
        &self.raw
    }

    pub(crate) fn run(
        self,
        overflow: OverflowPolicy,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
        verify: impl FnOnce(
            MirModule,
            &CancellationToken,
        ) -> Result<VerifiedMirModule, MirVerificationError>,
    ) -> Result<PassResult, MirVerificationError> {
        let mut work = Work {
            overflow,
            release: self.release,
            cancel,
            #[cfg(debug_assertions)]
            trace: self.trace,
        };
        work.check()?;
        let mut statistics = PassStatistics::default();
        let _stage = observe::span("mir.optimize");
        let mut raw = self.raw;
        observe::count("mir.optimized_functions", raw.functions.len());
        let layouts = if work.release {
            Layouts::new(&raw.structures, &raw.enumerations, &mut work)?
        } else {
            Layouts::default()
        };
        let parallel = jobs != NonZeroUsize::MIN && raw.functions.len() > 1;
        // A selected developer trace owns mutable, ordered pass diagnostics.
        #[cfg(debug_assertions)]
        let parallel = parallel && work.trace.is_none();
        if parallel {
            let workers = try_for_each_ordered(
                jobs,
                raw.functions.iter_mut(),
                |_: &mut (), function| {
                    let mut local = PassStatistics::default();
                    let mut worker = Work {
                        overflow,
                        release: self.release,
                        cancel,
                        #[cfg(debug_assertions)]
                        trace: None,
                    };
                    optimize_function(function, &layouts, &mut local, &mut worker)?;
                    Ok::<_, MirVerificationError>(local)
                },
                |local| {
                    statistics.constants_folded += local.constants_folded;
                    statistics.branches_simplified += local.branches_simplified;
                    statistics.dead_operations_removed += local.dead_operations_removed;
                    statistics.copies_removed += local.copies_removed;
                    statistics.constants_reused += local.constants_reused;
                    Ok(())
                },
            )?;
            observe::peak("mir.workers", workers);
        } else {
            observe::peak("mir.workers", 1);
            for function in &mut raw.functions {
                optimize_function(function, &layouts, &mut statistics, &mut work)?;
            }
        }
        #[cfg(debug_assertions)]
        let timer = work.trace.take().map(|trace| (trace, Instant::now()));
        drop(_stage);
        let _recheck = observe::span("mir.recheck");
        let module = verify(raw, cancel)?;
        #[cfg(debug_assertions)]
        if let Some((trace, start)) = timer {
            trace.finish(&module, start.elapsed(), &statistics);
        }
        Ok(PassResult { module, statistics })
    }
}

fn optimize_function(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let functions = slice::from_mut(function);

    // Keep the same pass sequence with and without observation.
    macro_rules! pass {
        ($pass:ident::$run:ident($($arg:expr),*)) => {{
            #[cfg(debug_assertions)]
            let timer = work.trace.as_ref().filter(|trace| trace.selects(functions[0].id)).map(|_| Instant::now());
            let _stage = observe::span(concat!("mir.pass.", stringify!($pass)));
            let result = $pass::$run($($arg),*);
            #[cfg(debug_assertions)]
            if let (Some(trace), Some(start)) = (work.trace.as_mut(), timer) {
                trace.pass(stringify!($pass), start.elapsed(), result.is_ok(), &functions[0]);
            }
            result?
        }};
    }

    pass!(constants::simplify(functions, statistics, work));
    // Rotate closed conditions before copy propagation shares their snapshots
    // with the body. The subsequent copy pass meets the new incoming edges.
    pass!(rotation::apply(&mut functions[0], work));
    if work.release {
        pass!(promotion::apply(&mut functions[0], work));
    }
    pass!(copies::simplify(&mut functions[0], statistics, work));
    if work.release {
        // Compose empty forwarding edges before matching constructors to
        // projected block parameters, including nested conditional results.
        pass!(cfg::apply(functions, work));
        pass!(memory::apply(functions, layouts, statistics, work));
        pass!(cse::apply(functions, work));
        pass!(licm::apply(functions, layouts, work));
    }
    // The final mark already sees live copies and all join inputs after forwarding,
    // CSE and LICM. Plan their cleanup there rather than replaying the pipeline.
    let removals = pass!(dead::find(functions, work));
    statistics.copies_removed += removals.forwarded_moves;
    statistics.dead_operations_removed += removals.len() - removals.forwarded_moves;
    if !removals.is_empty() {
        pass!(compaction::apply(functions, &removals, work));
    }
    Ok(())
}

struct Work<'a> {
    overflow: OverflowPolicy,
    release: bool,
    cancel: &'a CancellationToken,
    #[cfg(debug_assertions)]
    trace: Option<Trace>,
}

impl<'a> Work<'a> {
    #[cfg(test)]
    fn checked(cancel: &'a CancellationToken, release: bool) -> Self {
        Self {
            overflow: OverflowPolicy::Checked,
            release,
            cancel,
            #[cfg(debug_assertions)]
            trace: None,
        }
    }

    fn check(&self) -> Result<(), MirVerificationError> {
        check_cancel(self.cancel)
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), MirVerificationError> {
    cancel.check().map_err(|_| MirVerificationError {
        function: None,
        block: None,
        instruction: None,
        span: None,
        kind: MirVerificationErrorKind::Cancelled,
    })
}
