//! Per-compilation origin tree and cancellation-site coordinates.
use super::{JitBody, JitTrap, JitTrapOrigin, PollSite, ScalarSnapshot};
use crate::abi::representation::SlotType;

/// An inlined instruction key is a scope number and a verified word.
/// Only decoded original words can cross the Runtime or diagnostics ABI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingSet {
    pub scopes: Vec<InlineScope>,
    pub fragments: Vec<Fragment>,
    pub roots: Vec<SlotType>,
}

/// A total decision can select a normal return inside the caller. Its
/// other exit enters the original callee with full admission checks.
/// The success block owns the bypass poll and all deferred effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragment {
    pub call: usize,
    pub blocks: Vec<usize>,
    pub success: usize,
    pub residual: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineScope {
    pub target: usize,
    /// First nested operand in the caller's flat snapshot.
    pub operands: u32,
    /// Origin of the fresh definition and root banks. The immutable
    /// target owns the component declarations for these names.
    pub definitions: u32,
    pub roots: u16,
    /// Explicit scalar formals borrow the caller's evaluated SSA IDs.
    pub arguments: ScalarSnapshot,
    /// Leading formals read from the verified live receiver.
    pub inputs: Option<ReceiverFields>,
    /// Caller instruction key, which can itself belong to a parent scope.
    pub call: usize,
}

impl InlineScope {
    /// Recover a verified callee definition in this expansion. This
    /// includes formals, repeated arguments and independent group lanes.
    pub fn definition(self, id: u32, operands: &[u32]) -> Option<u32> {
        let prefix = self.inputs.map_or(0, |c| u32::from(c.scalars));
        if let Some(input) = id.checked_sub(prefix) {
            if input < u32::from(self.arguments.count) {
                return operands
                    .get(self.arguments.first.checked_add(input)? as usize)
                    .copied();
            }
            self.definitions
                .checked_add(id - u32::from(self.arguments.count))
        } else {
            self.definitions.checked_add(id)
        }
    }
}

/// Immutable prefix of an interface box or generated closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverFields {
    pub receiver: u32,
    pub refs: u16,
    pub scalars: u16,
}

impl WorkingSet {
    /// The first key of a scope's disjoint word range. Scope zero is the
    /// physical body. Each synthetic key must fit the u32 instruction fields.
    pub fn base(number: usize) -> Option<usize> {
        let base = number.checked_mul(JitTrap::PC_LIMIT)?;
        u32::try_from(base.checked_add(JitTrap::PC_LIMIT - 1)?).ok()?;
        Some(base)
    }

    /// Assign disjoint key spaces to repeated instantiations of one body.
    pub fn scope(&self, key: usize) -> Option<InlineScope> {
        self.scopes
            .get((key / JitTrap::PC_LIMIT).checked_sub(1)?)
            .copied()
    }

    pub fn word(key: usize) -> usize {
        key % JitTrap::PC_LIMIT
    }

    pub fn physical(&self, mut key: usize) -> usize {
        while let Some(scope) = self.scope(key) {
            key = scope.call;
        }
        key
    }
}

impl PollSite {
    const WORD_BITS: u32 = 20;
    /// Exclusive bound of either word lane in a native poll callback.
    pub const PC_LIMIT: usize = 1 << Self::WORD_BITS;
    const BODY_LIMIT: u64 = 1 << (64 - 2 - 2 * Self::WORD_BITS);
    const BACK_EDGE: usize = 1 << (usize::BITS - 1);
    /// A register-only activation has no frame to publish. Its caller
    /// relays a cancellation status just like any other terminal failure.
    pub const UNFRAMED: usize = 1 << (usize::BITS - 2);

    /// Unexpanded origins use the status PC lane without any host flags.
    pub fn word(self) -> Option<u32> {
        let (Self::Instruction(pc) | Self::ForLoopBackEdge(pc)) = self;
        (pc < JitTrap::PC_LIMIT).then_some(pc as u32)
    }

    pub fn encode(self) -> Option<usize> {
        let (pc, flag) = match self {
            Self::Instruction(pc) => (pc, 0),
            Self::ForLoopBackEdge(pc) => (pc, Self::BACK_EDGE),
        };
        (pc < Self::PC_LIMIT).then_some(pc | flag)
    }

    /// Publish the innermost poll and the nearest real caller together.
    /// The high bit continues to distinguish a taken ForLoop edge.
    pub fn in_frame(
        self,
        working: &WorkingSet,
        input: &[Option<JitBody>],
    ) -> Option<(Self, usize)> {
        let (Self::Instruction(key) | Self::ForLoopBackEdge(key)) = self;
        let Some(scope) = working.scope(key) else {
            return Some((self, self.encode()?));
        };
        let word = WorkingSet::word(key);
        let site = match self {
            Self::Instruction(_) => Self::Instruction(word),
            Self::ForLoopBackEdge(_) => Self::ForLoopBackEdge(word),
        };
        let caller = working.physical(key).checked_add(1)?;
        let target = u64::try_from(JitBody::runtime_origin(input, scope.target)).ok()?;
        if usize::BITS < 64 || caller >= Self::PC_LIMIT || target >= Self::BODY_LIMIT {
            return None;
        }
        let extra = ((caller as u64) << Self::WORD_BITS) | (target << (2 * Self::WORD_BITS));
        Some((site, site.encode()? | extra as usize))
    }

    pub fn inlined(raw: usize) -> Option<(Self, Option<JitTrapOrigin>)> {
        const MASK: u64 = PollSite::PC_LIMIT as u64 - 1;
        let raw = raw & !Self::UNFRAMED;
        let bits = (raw & !Self::BACK_EDGE) as u64;
        if bits <= MASK {
            return Some((Self::decode(raw)?, None));
        }
        if usize::BITS < 64 {
            return None;
        }
        let caller = ((bits >> Self::WORD_BITS) & MASK).checked_sub(1)?;
        let target = bits >> (2 * Self::WORD_BITS);
        Some((
            Self::decode(raw & (Self::BACK_EDGE | MASK as usize))?,
            Some(JitTrapOrigin {
                body: target as u32,
                caller_pc: caller as u32,
            }),
        ))
    }

    pub fn decode(site: usize) -> Option<Self> {
        let pc = site & !Self::BACK_EDGE;
        if pc >= Self::PC_LIMIT {
            return None;
        }
        Some(if site == pc {
            Self::Instruction(pc)
        } else {
            Self::ForLoopBackEdge(pc)
        })
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_pointer_width = "64")]
    use super::{InlineScope, JitTrapOrigin, PollSite};
    use super::{JitTrap, WorkingSet};

    #[test]
    fn native_status_accepts_every_representable_word() {
        let word = JitTrap::PC_LIMIT - 1;
        let status = JitTrap::Overflow.status(word).unwrap();
        assert_eq!(
            JitTrap::from_status(status),
            Some((JitTrap::Overflow, word))
        );
        assert_eq!(JitTrap::Overflow.status(word + 1), None);
        assert_eq!(WorkingSet::base(255), Some(255 << 24));
        assert_eq!(WorkingSet::base(256), None);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn packed_poll_uses_whole_lanes_and_reserves_zero_caller() {
        let mut work = WorkingSet {
            scopes: vec![InlineScope {
                target: (1 << 22) - 1,
                operands: 0,
                definitions: 0,
                roots: 0,
                arguments: Default::default(),
                inputs: None,
                call: (1 << 20) - 2,
            }],
            ..WorkingSet::default()
        };
        let word = (1 << 20) - 1;
        let site = PollSite::ForLoopBackEdge(WorkingSet::base(1).unwrap() + word);
        let (site_in_scope, encoded) = site.in_frame(&work, &[]).unwrap();
        assert_eq!(site_in_scope, PollSite::ForLoopBackEdge(word));
        assert_eq!(
            PollSite::inlined(encoded | PollSite::UNFRAMED),
            Some((
                site_in_scope,
                Some(JitTrapOrigin {
                    body: (1 << 22) - 1,
                    caller_pc: (1 << 20) - 2,
                }),
            ))
        );
        assert_eq!(PollSite::inlined(1 << 40), None);
        work.scopes[0].target += 1;
        assert_eq!(site.in_frame(&work, &[]), None);
        work.scopes[0].target = 100_000;
        assert!(site.in_frame(&work, &[]).is_some());
        work.scopes[0].call += 1;
        assert_eq!(site.in_frame(&work, &[]), None);
        assert_eq!(PollSite::Instruction(word + 1).encode(), None);
    }
}
