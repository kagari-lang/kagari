//! Liveness of initialized local shadow slots. The overlapping outgoing
//! window follows its own argument staging and transfer rules.

/// The original word PC orders both sides of a call. Only a call
/// with transferred inputs may use the second position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pc: u32,
    handed_off: bool,
}

impl Point {
    /// Before the operation reads any local operands.
    pub fn before(pc: u32) -> Self {
        Self {
            pc,
            handed_off: false,
        }
    }

    /// After target selection and argument transfer, before the result.
    pub fn suspended(pc: u32) -> Self {
        Self {
            pc,
            handed_off: true,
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
