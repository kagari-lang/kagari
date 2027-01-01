//! Bounded work shared by the final machine plan and live admission.
use super::{Assumption, JitTargets};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::collections::HashSet;

const PROOF_FANOUT: usize = 32;
pub const RECOVERY_WORK: usize = 32768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Complete,
    OverBudget,
    MissingCore,
    Rejected,
}

impl JitTargets {
    pub fn end(self) -> usize {
        match self {
            Self::Eager(end) => end,
            Self::Worker | Self::Exact => 1,
        }
    }
}

impl Assumption {
    pub fn input(self) -> u32 {
        match self {
            Self::Binding(i) | Self::Private(i) | Self::Receivers { input: i, .. } => i,
        }
    }
}

/// Charge each assumption once per expanded implementation. Only a private
/// transfer imports a second implementation. The visitor owns live checks;
/// discard its partial results unless the walk completes.
pub fn walk<'a>(
    root: usize,
    direct: &'a [Assumption],
    core: impl Fn(usize) -> Option<&'a [Assumption]>,
    mut visit: impl FnMut(Assumption) -> bool,
    cancel: &CancellationToken,
) -> Result<Outcome, Cancelled> {
    cancel.check()?;
    let mut remaining = direct.len().saturating_mul(PROOF_FANOUT).min(RECOVERY_WORK);
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    let mut evidence = direct;
    loop {
        for &fact in evidence {
            cancel.check()?;
            let Some(left) = remaining.checked_sub(1) else {
                return Ok(Outcome::OverBudget);
            };
            remaining = left;
            if !visit(fact) {
                return Ok(Outcome::Rejected);
            }
            if let Assumption::Private(target) = fact {
                let target = target as usize;
                if target != root && seen.insert(target) {
                    pending.push(target);
                }
            }
        }
        let Some(target) = pending.pop() else {
            return Ok(Outcome::Complete);
        };
        cancel.check()?;
        let Some(child) = core(target) else {
            return Ok(Outcome::MissingCore);
        };
        evidence = child;
    }
}

#[cfg(test)]
mod tests {
    use super::{Assumption::*, *};

    #[test]
    fn private_ring_charges_edges_not_paths_or_folded_implementations() {
        let cancel = CancellationToken::default();
        let root = [Private(1)];
        let mut child = vec![Binding(2); 30];
        child.push(Private(0));
        let check = |facts: &[Assumption]| {
            walk(0, &root, |i| (i == 1).then_some(facts), |_| true, &cancel).unwrap()
        };
        assert_eq!(check(&child), Outcome::Complete);
        child.push(Private(0));
        assert_eq!(check(&child), Outcome::OverBudget);
        assert_eq!(
            walk(0, &root, |_| None, |_| true, &cancel),
            Ok(Outcome::MissingCore)
        );
        assert_eq!(
            walk(0, &root, |_| None, |_| false, &cancel),
            Ok(Outcome::Rejected)
        );
        cancel.cancel();
        assert!(walk(0, &[], |_| None, |_| true, &cancel).is_err());
    }
}
