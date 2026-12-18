//! Per-compilation origin tree and cancellation-site coordinates.
use super::{JitTrapOrigin, PollSite, ScalarSnapshot};
use crate::{
    abi::representation::SlotType,
    decode_limits::{MAX_FUNCTIONS, MAX_INSTRUCTIONS},
};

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
    /// Assign disjoint key spaces to repeated instantiations of one body.
    pub fn scope(&self, key: usize) -> Option<InlineScope> {
        self.scopes
            .get((key / MAX_INSTRUCTIONS).checked_sub(1)?)
            .copied()
    }

    pub fn word(key: usize) -> usize {
        key % MAX_INSTRUCTIONS
    }

    pub fn physical(&self, mut key: usize) -> usize {
        while let Some(scope) = self.scope(key) {
            key = scope.call;
        }
        key
    }
}

const _: () = assert!(MAX_INSTRUCTIONS < 1 << 20 && MAX_FUNCTIONS <= 1 << 16);

impl PollSite {
    const BACK_EDGE: usize = 1 << (usize::BITS - 1);
    /// A register-only activation has no frame to publish. Its caller
    /// relays a cancellation status just like any other terminal failure.
    pub const UNFRAMED: usize = 1 << (usize::BITS - 2);

    pub fn encode(self) -> usize {
        match self {
            Self::Instruction(pc) => pc,
            Self::ForLoopBackEdge(pc) => pc | Self::BACK_EDGE,
        }
    }

    /// Publish the innermost poll and the nearest real caller together.
    /// The high bit continues to distinguish a taken ForLoop edge.
    pub fn in_frame(self, working: &WorkingSet) -> Option<(Self, usize)> {
        let (Self::Instruction(key) | Self::ForLoopBackEdge(key)) = self;
        let Some(scope) = working.scope(key) else {
            return Some((self, self.encode()));
        };
        let word = WorkingSet::word(key);
        let site = match self {
            Self::Instruction(_) => Self::Instruction(word),
            Self::ForLoopBackEdge(_) => Self::ForLoopBackEdge(word),
        };
        if usize::BITS < 64 || scope.target >= MAX_FUNCTIONS {
            return None;
        }
        let extra = ((working.physical(key) as u64 + 1) << 20) | ((scope.target as u64) << 40);
        Some((site, site.encode() | extra as usize))
    }

    pub fn inlined(raw: usize) -> Option<(Self, Option<JitTrapOrigin>)> {
        const MASK: u64 = (1 << 20) - 1;
        let raw = raw & !Self::UNFRAMED;
        let bits = (raw & !Self::BACK_EDGE) as u64;
        if bits <= MASK {
            return Some((Self::decode(raw)?, None));
        }
        let caller = ((bits >> 20) & MASK).checked_sub(1)?;
        let target = bits >> 40;
        if caller >= MAX_INSTRUCTIONS as u64 || target >= MAX_FUNCTIONS as u64 {
            return None;
        }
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
        if pc >= MAX_INSTRUCTIONS {
            return None;
        }
        Some(if site == pc {
            Self::Instruction(pc)
        } else {
            Self::ForLoopBackEdge(pc)
        })
    }
}
