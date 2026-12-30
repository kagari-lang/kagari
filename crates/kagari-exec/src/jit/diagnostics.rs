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
}

impl DirectDecision {
    /// Only for an observed bridge at this site. A checked direct call
    /// falls back before entry on missing permission or insufficient stack.
    pub fn miss(&self, permission: JitCapacity) -> Option<&'static str> {
        (self.route == "checked").then_some(if permission == JitCapacity::CURRENT {
            "machine"
        } else {
            "permission"
        })
    }
}

#[test]
fn only_checked_bridges_distinguish_permission_from_stack_misses() {
    let mut site = DirectDecision {
        pc: 0,
        target: Some(1),
        expansion: "none",
        route: "checked",
    };
    assert_eq!(site.miss(JitCapacity::CURRENT), Some("machine"));
    assert_eq!(site.miss(JitCapacity::RETAINED), Some("permission"));
    assert_eq!(site.miss(JitCapacity::INACTIVE), Some("permission"));
    for route in ["reserved", "eliminated", "no-local-route"] {
        site.route = route;
        assert_eq!(site.miss(JitCapacity::CURRENT), None);
    }
}
