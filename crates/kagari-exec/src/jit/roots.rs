//! A native caller's local references after argument handoff. Each
//! lane covers 64 consecutive declarations. The child owns the window.

/// Calls since the preceding run through this word PC (inclusive)
/// have the same live bits. Missing trailing runs are empty.
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub through: u32,
    pub live: u64,
}

/// Original call continuations in increasing word PC order within each lane.
#[derive(Debug, PartialEq, Eq)]
pub struct SuspendedRoots {
    pub lanes: Box<[Box<[Run]>]>,
}

impl SuspendedRoots {
    /// Look up only a verified direct or closure call in the defining body.
    pub fn masks(&self, pc: u32) -> impl Iterator<Item = u64> + '_ {
        self.lanes.iter().map(move |runs| {
            let at = runs.partition_point(|run| run.through < pc);
            runs.get(at).map_or(0, |run| run.live)
        })
    }
}
