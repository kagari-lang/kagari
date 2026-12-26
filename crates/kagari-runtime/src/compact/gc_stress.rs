//! Deterministic collection requests at existing actor safepoints.

use std::num::NonZeroU64;

/// Schedule version 1 starts with opportunity one using the supplied phase.
#[derive(Clone, Copy, Debug)]
pub enum Schedule {
    Every(NonZeroU64),
    /// SplitMix64 over the seed and opportunity ordinal. One in four is selected.
    Seeded(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    pub opportunities: u64,
    pub requested: u64,
    pub deferred: u64,
    pub completed: u64,
    /// Committed young collections, including stops below a Major trigger.
    pub minors: u64,
    /// Young commits sharing an active old trace, including closing checks.
    pub interleaved_minors: u64,
    /// Young commits while a prior Major still owns frozen storage.
    pub sweeping_minors: u64,
    /// Rolling digest of realized stress collection opportunity ordinals.
    pub decisions: u64,
}

pub(crate) struct Stress {
    schedule: Schedule,
    pending: bool,
    statistics: Statistics,
}

impl Stress {
    pub(crate) fn new(schedule: Schedule) -> Self {
        Self {
            schedule,
            pending: false,
            statistics: Statistics::default(),
        }
    }

    pub(crate) fn poll(&mut self, admissible: bool) -> bool {
        let stats = &mut self.statistics;
        stats.opportunities += 1;
        let selected = match self.schedule {
            Schedule::Every(interval) => stats.opportunities.is_multiple_of(interval.get()),
            Schedule::Seeded(seed) => mix(seed.wrapping_add(stats.opportunities)) & 3 == 0,
        };
        stats.requested += u64::from(selected);
        self.pending |= selected;
        if self.pending && !admissible {
            stats.deferred += 1;
        }
        self.pending && admissible
    }

    pub(crate) fn completed(&mut self) {
        self.pending = false;
        self.statistics.completed += 1;
        self.statistics.decisions = mix(self.statistics.decisions ^ self.statistics.opportunities);
    }

    pub(crate) fn committed_minor(&mut self, marking: bool, sweeping: bool) {
        self.statistics.interleaved_minors += u64::from(marking);
        self.statistics.sweeping_minors += u64::from(sweeping);
        self.statistics.minors += 1;
    }

    pub(crate) fn statistics(&self) -> Statistics {
        self.statistics
    }
}

fn mix(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}
