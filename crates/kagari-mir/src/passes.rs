//! Bounded scalar simplification and dead pure-operation cleanup.
//!
//! These passes preserve effect order and source provenance. Dead operations and
//! their parallel span/scope entries are deleted only when that does not lose an
//! observation. Fresh verification rebuilds logical offsets, roots, safepoints
//! and debug facts. No charge-only operations
//! survive. Pass work limits bound compilation, not script execution.
//!
//! With debug assertions, set `KAGARI_DEV_MIR` to an exact MIR function name
//! for before/after MIR, CFG and pass diagnostics on stderr. Use `kg inspect`
//! on the resulting artifact for physical instructions and slot counts.
#[cfg(debug_assertions)]
use self::diagnostics::Trace;
use self::memory::Layouts;
use crate::{
    function::MirFunction,
    verify::{MirVerificationError, MirVerificationErrorKind, VerifiedMirModule, verify_mir},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::arithmetic::OverflowPolicy;
use std::slice;
#[cfg(debug_assertions)]
use std::time::Instant;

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

#[derive(Debug, Clone)]
pub struct PassOptions {
    pub level: OptLevel,
    /// Per-body visits, operand accesses, scratch initialization and compaction moves.
    /// MIR verification/analysis additionally enforces its own resource bounds.
    pub max_work: usize,
}

impl Default for PassOptions {
    fn default() -> Self {
        Self {
            level: OptLevel::Release,
            max_work: 1_000_000,
        }
    }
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
    let mut work = Work {
        overflow,
        used: 0,
        limit: options.max_work,
        release: options.level == OptLevel::Release,
        cancel,
        #[cfg(debug_assertions)]
        trace: None,
    };
    work.charge(0)?;
    let mut statistics = PassStatistics::default();
    if options.level == OptLevel::None {
        return Ok(PassResult { module, statistics });
    }
    #[cfg(debug_assertions)]
    {
        work.trace = Trace::begin(&module, options);
    }
    let mut raw = module.into_unverified();
    let layouts = if work.release {
        Layouts::new(&raw.structures, &raw.enumerations, &mut work)?
    } else {
        Layouts::default()
    };
    for function in &mut raw.functions {
        work.used = 0;
        #[cfg(debug_assertions)]
        if let Some(trace) = &mut work.trace {
            trace.begin_function();
        }
        optimize_function(function, &layouts, &mut statistics, &mut work)?;
    }
    #[cfg(debug_assertions)]
    let timer = work.trace.take().map(|trace| (trace, Instant::now()));
    let module = verify_mir(raw, cancel)?;
    #[cfg(debug_assertions)]
    if let Some((trace, start)) = timer {
        trace.finish(&module, start.elapsed(), &statistics);
    }
    Ok(PassResult { module, statistics })
}

fn optimize_function(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let functions = slice::from_mut(function);

    // Keep a single pass sequence. In release builds this expands to just the call and `?`.
    macro_rules! pass {
        ($pass:ident::$run:ident($($arg:expr),*)) => {{
            #[cfg(debug_assertions)]
            let timer = work.trace.as_ref().filter(|trace| trace.selects(functions[0].id)).map(|_| Instant::now());
            let result = $pass::$run($($arg),*);
            #[cfg(debug_assertions)]
            if let (Some(trace), Some(start)) = (work.trace.as_mut(), timer) {
                trace.pass(stringify!($pass), start.elapsed(), work.used, result.is_ok(), &functions[0]);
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
    used: usize,
    limit: usize,
    cancel: &'a CancellationToken,
    #[cfg(debug_assertions)]
    trace: Option<Trace>,
}

impl<'a> Work<'a> {
    #[cfg(test)]
    fn checked(cancel: &'a CancellationToken, release: bool, limit: usize) -> Self {
        Self {
            overflow: OverflowPolicy::Checked,
            release,
            limit,
            used: 0,
            cancel,
            #[cfg(debug_assertions)]
            trace: None,
        }
    }

    fn charge(&mut self, count: usize) -> Result<(), MirVerificationError> {
        let error = |kind| MirVerificationError {
            function: None,
            block: None,
            instruction: None,
            span: None,
            kind,
        };
        self.cancel
            .check()
            .map_err(|_| error(MirVerificationErrorKind::Cancelled))?;
        self.used = self.used.saturating_add(count);
        if self.used > self.limit {
            return Err(error(MirVerificationErrorKind::Limit {
                resource: "MIR optimization work",
                limit: self.limit,
            }));
        }
        Ok(())
    }
}
