//! Call planning evidence for diagnostic builds.
use super::JitCapacity;

/// Diagnostic evidence for an original, unscoped direct call in the current entry.
/// This never authorizes a transfer and is outside the machine ABI.
#[derive(Debug)]
pub struct DirectDecision {
    pub pc: usize,
    pub target: Option<usize>,
    pub expansion: &'static str,
    pub route: &'static str,
    pub demand: Option<u64>,
    pub literals: Option<u64>,
}

impl DirectDecision {
    /// The lowest failed lane is authoritative. Higher lanes can borrow.
    pub fn miss(&self, capacity: JitCapacity, constant_owner: u64) -> Option<&'static str> {
        if let Some(need) = self.demand {
            let failed = capacity.0.wrapping_sub(need) & JitCapacity::GUARDS;
            if failed != 0 {
                let lane = failed.trailing_zeros() as usize / 16;
                return Some(["frames", "machine", "references", "scalars"][lane]);
            }
        }
        self.literals
            .filter(|owner| *owner != constant_owner)
            .map(|_| "literal-owner")
    }
}

#[test]
fn capacity_borrows_do_not_mask_the_first_miss() {
    let site = DirectDecision {
        pc: 0,
        target: Some(1),
        expansion: "none",
        route: "checked",
        demand: JitCapacity::demand(1, 1, [2, 3]),
        literals: Some(7),
    };
    let check = |f, m, banks| site.miss(JitCapacity::available(f, m, banks), 8);
    assert_eq!(check(0, 1, [2, 3]), Some("frames"));
    assert_eq!(check(1, 0, [2, 3]), Some("machine"));
    assert_eq!(check(1, 1, [1, 3]), Some("references"));
    assert_eq!(check(1, 1, [2, 2]), Some("scalars"));
    assert_eq!(check(1, 1, [2, 3]), Some("literal-owner"));
    assert_eq!(site.miss(JitCapacity::available(1, 1, [2, 3]), 7), None);
}
