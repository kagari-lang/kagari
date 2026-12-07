//! Bounded scalar simplification and dead pure-operation cleanup.
//!
//! These passes preserve effect order and source provenance. Dead operations and
//! their parallel span/scope entries are deleted only when that does not lose an
//! observation. Fresh verification rebuilds logical offsets, roots, safepoints
//! and debug facts. No charge-only operations
//! survive. Pass work limits bound compilation, not script execution.
use kagari_base::cancellation::CancellationToken;

use crate::verify::{
    MirVerificationError, MirVerificationErrorKind, VerificationBudget, VerifiedMirModule,
    verify_local_with_budget,
};
mod cfg;
mod compaction;
mod constants;
mod copies;
mod cse;
mod dead;
mod licm;
mod memory;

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
    /// Visits, operand accesses, temporary-state initialization and compaction moves.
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

/// Consume the old seal. Intermediate edits cannot be passed to a backend, and
/// successful results contain fresh verification, liveness, roots and debug facts.
/// Cancellation or resource exhaustion returns no partially transformed module.
pub fn optimize(
    module: VerifiedMirModule,
    options: &PassOptions,
    cancel: &CancellationToken,
) -> Result<PassResult, MirVerificationError> {
    optimize_with_budget(module, options, cancel, &mut VerificationBudget::default())
}

pub(crate) fn optimize_with_budget(
    module: VerifiedMirModule,
    options: &PassOptions,
    cancel: &CancellationToken,
    budget: &mut VerificationBudget,
) -> Result<PassResult, MirVerificationError> {
    let mut work = Work {
        used: 0,
        limit: options.max_work,
        cancel,
    };
    work.charge(0)?;
    let mut statistics = PassStatistics::default();
    if options.level == OptLevel::None {
        return Ok(PassResult { module, statistics });
    }
    let mut raw = module.into_unverified();
    constants::simplify(&mut raw, &mut statistics, &mut work)?;
    // Rotate closed conditions before copy propagation shares their snapshots
    // with the body. The subsequent copy pass meets the new incoming edges.
    rotation::apply(&mut raw, &mut work)?;
    copies::simplify(&mut raw, &mut statistics, &mut work)?;
    if options.level == OptLevel::Release {
        memory::apply(&mut raw, &mut statistics, &mut work)?;
        cfg::apply(&mut raw, &mut work)?;
        cse::apply(&mut raw, &mut work)?;
        licm::apply(&mut raw, &mut work)?;
    }
    let removals = dead::find(&raw, &mut work)?;
    statistics.dead_operations_removed += removals.len();
    if !removals.is_empty() {
        compaction::apply(&mut raw, &removals, &mut work)?;
    }
    let module = verify_local_with_budget(raw, cancel, budget)?;
    Ok(PassResult { module, statistics })
}

struct Work<'a> {
    used: usize,
    limit: usize,
    cancel: &'a CancellationToken,
}

impl Work<'_> {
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
