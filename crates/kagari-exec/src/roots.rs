//! Liveness of initialized local shadow slots. The overlapping outgoing
//! window follows its own argument staging and transfer rules.

use std::sync::Arc;

/// Only the liveness map survives compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootFacts {
    pub map: Arc<LocalRoots>,
    pub usage: Box<[Usage]>,
}

/// Static frequencies per local before call substitution. An operation
/// requiring a frame can lose that requirement after linking or expansion.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub reads: u32,
    /// Includes temporary definitions. Zero proves that an input home
    /// is never reassigned, even on a backedge. GC can still refresh it.
    pub writes: u32,
    /// Live before and after a potentially stateful operation count independently.
    pub exposures: u32,
}

/// Order local uses, suspended calls and successful continuations at
/// one original word. Only a call can have a suspended position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pc: u32,
    phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Before,
    Suspended,
    After,
}

impl Point {
    /// Before the operation reads any local operands.
    pub fn before(pc: u32) -> Self {
        Self {
            pc,
            phase: Phase::Before,
        }
    }

    /// After target selection and argument transfer, before the result.
    pub fn suspended(pc: u32) -> Self {
        Self {
            pc,
            phase: Phase::Suspended,
        }
    }

    /// A successful continuation, including live results written by Runtime.
    pub fn after(pc: u32) -> Self {
        Self {
            pc,
            phase: Phase::After,
        }
    }
}

/// Points since the preceding run through this point (inclusive)
/// have the same live bits. Missing trailing runs are empty.
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub through: Point,
    pub live: u64,
}

/// Each lane covers 64 consecutive declarations in the defining body.
#[derive(Debug, PartialEq, Eq)]
pub struct LocalRoots {
    pub locals: usize,
    pub lanes: Box<[Box<[Run]>]>,
}

impl LocalRoots {
    /// Look up a reachable operation or suspended call in the defining body.
    pub fn masks(&self, point: Point) -> impl Iterator<Item = u64> + '_ {
        self.lanes.iter().map(move |runs| {
            let at = runs.partition_point(|run| run.through < point);
            runs.get(at).map_or(0, |run| run.live)
        })
    }
}
