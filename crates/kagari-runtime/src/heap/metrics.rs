//! Diagnostic builds only. Timestamp before output. Census runs also enable
//! jit-dump and must never supply throughput, RSS or pause comparisons.

use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

use super::{
    GcHeap,
    collection::{Collection, Stop},
    roots::MachineWalk,
};

#[derive(Default)]
pub(super) struct Metrics {
    pub(super) pages: usize,
    pub(super) blocks: usize,
    pub(super) parents: usize,
    pub(super) releases: usize,
    pub(super) cards: usize,
    pub(super) dirty_cards: usize,
    pub(super) cleared: usize,
    pub(super) edges: usize,
    pub(super) revisited: usize,
    pub(super) roots: usize,
    pub(super) roots_end: Option<Instant>,
    #[cfg(feature = "jit-dump")]
    pub(super) detail: Detail,
}

/// Intrusive work counts and clocks stay out of pause comparisons.
#[cfg(feature = "jit-dump")]
#[derive(Default)]
pub(super) struct Detail {
    census: [usize; 3],
    pub(super) gray: usize,
    pub(super) tails: usize,
    pub(super) dirty_time: Duration,
    pub(super) finalize: Duration,
    pub(super) retire: Duration,
    pub(super) literals: Duration,
    pub(super) detached: [usize; 3],
}

/// A poll can contain multiple transactions with no mutator work
/// between them. Subtract only diagnostic writes from its wall clock.
#[derive(Default)]
pub(super) struct Poll {
    output: Duration,
    stops: usize,
    pace: Option<(usize, usize, usize)>,
}

impl GcHeap {
    pub(super) fn record_end(&self) {
        // An allocation may follow the last collection. Report its
        // charge without a counter or a timer on the allocation path.
        let _ = writeln!(io::stderr().lock(), "GC_END,{}", self.live_bytes);
    }

    pub(crate) fn start_poll(&mut self) -> Instant {
        self.poll = Poll::default();
        Instant::now()
    }

    pub(super) fn record_pace(&mut self, debt: usize, steps: usize, credit: usize) {
        self.poll.pace = Some((debt, steps, credit));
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
        if let Some((debt, steps, credit)) = self.poll.pace {
            let _ = writeln!(
                io::stderr().lock(),
                "GC_PACE,{debt},{steps},{credit},{},{}",
                self.live_bytes,
                self.next_threshold
            );
        }
    }

    // The age projection is still intact. Count fresh objects without
    // maintaining a second set of every address from the last collection.
    #[cfg(feature = "jit-dump")]
    pub(super) fn census(&mut self, kind: Collection) {
        let [mut live, mut promoted, mut allocated] = self.classes.census(kind);
        let frozen = self.phase.frozen_blocks();
        for (index, block) in self.individual.iter().enumerate() {
            let ptr = block.object_ptr();
            // SAFETY: the stopped heap owns all initialized blocks until sweep.
            let (marked, young) = unsafe { (ptr.is_marked(), !ptr.is_old()) };
            live += usize::from(marked || (kind == Collection::Minor && !young && index >= frozen));
            promoted += usize::from(young && marked);
            allocated += usize::from(young);
        }
        self.metrics.detail.census = [live, promoted, allocated];
    }

    pub(super) fn record_stop(
        &mut self,
        stop: Stop,
        before: usize,
        start: Instant,
        commit: Option<(Instant, Instant)>,
    ) {
        let end = Instant::now();
        let walk = MachineWalk::take();
        if walk.segments != 0 {
            // The already validated youngest needs no second lookup.
            let _ = writeln!(
                io::stderr().lock(),
                "WALK,{},{},{},{},{},{}",
                walk.elapsed.as_nanos(),
                walk.segments,
                walk.frames,
                walk.empty,
                walk.frames - walk.segments,
                walk.runs
            );
        }
        let (mark, sweep) = commit.unwrap_or((end, end));
        let phase = match stop {
            Stop::Trace(Collection::Full) => "full",
            Stop::Trace(Collection::Minor) => "minor",
            Stop::Start(_) => "start",
            Stop::Mark(_) => "mark",
            Stop::Remark => "remark",
            Stop::Drain => "drain",
            Stop::Finish => "finish",
            Stop::Sweep(_) | Stop::RecoverSweep(_) => "sweep",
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
        if matches!(
            stop,
            Stop::Sweep(_) | Stop::RecoverSweep(_) | Stop::DrainSweep
        ) {
            let _ = writeln!(io::stderr().lock(), "GC_RELEASES,{}", m.releases);
        }
        #[cfg(feature = "jit-dump")]
        {
            let detail = &m.detail;
            let [payloads, leases, futures] = detail.detached;
            let _ = writeln!(
                io::stderr().lock(),
                "GC_DETAIL,{},{},{},{},{},{},{},{payloads},{leases},{futures}",
                detail.gray,
                detail.tails,
                detail.dirty_time.as_nanos(),
                (sweep - mark - detail.finalize).as_nanos(),
                detail.finalize.as_nanos(),
                detail.retire.as_nanos(),
                detail.literals.as_nanos()
            );
        }
        #[cfg(feature = "jit-dump")]
        if stop.collection().is_some() {
            let [live, promoted, allocated] = m.detail.census;
            let _ = writeln!(
                io::stderr().lock(),
                "GC_SURVIVORS,{live},{promoted},{allocated}"
            );
        }
        self.poll.stops += 1;
        self.poll.output += end.elapsed();
    }
}
