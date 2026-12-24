//! Diagnostic builds only. Timestamp before output. Census runs also enable
//! jit-dump and must never supply throughput, RSS or pause comparisons.

use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

use super::{
    GcHeap,
    collection::{Collection, Stop},
};

#[derive(Default)]
pub(super) struct Metrics {
    pub(super) pages: usize,
    pub(super) blocks: usize,
    pub(super) parents: usize,
    pub(super) cards: usize,
    pub(super) dirty_cards: usize,
    pub(super) cleared: usize,
    pub(super) edges: usize,
    pub(super) revisited: usize,
    pub(super) roots: usize,
    pub(super) roots_end: Option<Instant>,
    #[cfg(feature = "jit-dump")]
    pub(super) census: [usize; 3],
}

/// A poll can contain multiple transactions with no mutator work
/// between them. Subtract only diagnostic writes from its wall clock.
#[derive(Default)]
pub(super) struct Poll {
    output: Duration,
    stops: usize,
}

impl GcHeap {
    pub(crate) fn start_poll(&mut self) -> Instant {
        self.poll = Poll::default();
        Instant::now()
    }

    pub(crate) fn record_poll(&self, start: Instant, prepared: Duration) {
        let elapsed = start.elapsed() - self.poll.output;
        let _ = writeln!(
            io::stderr().lock(),
            "GC_POLL,{},{},{}",
            elapsed.as_nanos(),
            prepared.as_nanos(),
            self.poll.stops
        );
    }

    // The age projection is still intact. Count fresh objects without
    // maintaining a second set of every address from the last collection.
    #[cfg(feature = "jit-dump")]
    pub(super) fn census(&mut self, kind: Collection) {
        let [mut live, mut promoted, mut allocated] = self.classes.census(kind);
        allocated -= usize::from(self.reserved_string.is_some());
        let frozen = self.phase.frozen_blocks();
        for (index, block) in self.individual.iter().enumerate() {
            let ptr = block.object_ptr();
            // SAFETY: the stopped heap owns all initialized blocks until sweep.
            let (marked, young) = unsafe { (ptr.is_marked(), !ptr.is_old()) };
            live += usize::from(marked || (kind == Collection::Minor && !young && index >= frozen));
            promoted += usize::from(young && marked);
            allocated += usize::from(young);
        }
        self.metrics.census = [live, promoted, allocated];
    }

    pub(super) fn record_stop(
        &mut self,
        stop: Stop,
        before: usize,
        start: Instant,
        commit: Option<(Instant, Instant)>,
    ) {
        let end = Instant::now();
        let (mark, sweep) = commit.unwrap_or((end, end));
        let phase = match stop {
            Stop::Trace(Collection::Full) => "full",
            Stop::Trace(Collection::Minor) => "minor",
            Stop::Start(_) => "start",
            Stop::Mark(_) => "mark",
            Stop::Remark => "remark",
            Stop::Drain => "drain",
            Stop::Finish => "finish",
            Stop::Sweep(_) => "sweep",
            Stop::DrainSweep => "drain_sweep",
        };
        let m = &mut self.metrics;
        let roots = m.roots_end.take().unwrap_or(start);
        let _ = writeln!(
            io::stderr().lock(),
            "GC,{phase},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            (end - start).as_nanos(),
            (roots - start).as_nanos(),
            (mark - roots).as_nanos(),
            (sweep - mark).as_nanos(),
            (end - sweep).as_nanos(),
            before,
            self.live_bytes,
            m.roots,
            m.edges,
            m.revisited,
            self.classes.attached_bytes(),
            m.pages,
            m.blocks,
            m.parents,
            m.cards,
            m.dirty_cards,
            m.cleared,
            self.dirty.parents.capacity()
        );
        #[cfg(feature = "jit-dump")]
        if stop.collection().is_some() {
            let [live, promoted, allocated] = m.census;
            let _ = writeln!(
                io::stderr().lock(),
                "GC_SURVIVORS,{live},{promoted},{allocated}"
            );
        }
        self.poll.stops += 1;
        self.poll.output += end.elapsed();
    }
}
