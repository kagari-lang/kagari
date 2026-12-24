//! Diagnostic builds only. Timestamp before output. Census runs also enable
//! jit-dump and must never supply throughput, RSS or pause comparisons.

use std::{
    io::{self, Write},
    time::Instant,
};

use super::GcHeap;

#[derive(Default)]
pub(super) struct Metrics {
    pub(super) edges: usize,
    pub(super) revisited: usize,
    pub(super) roots: usize,
    pub(super) roots_end: Option<Instant>,
    #[cfg(feature = "jit-dump")]
    census: [usize; 3],
}

impl GcHeap {
    // The age projection is still intact. Count fresh objects without
    // maintaining a second set of every address from the last collection.
    #[cfg(feature = "jit-dump")]
    pub(super) fn census(&mut self) {
        let [mut live, mut promoted, mut allocated] = self.classes.census();
        allocated -= usize::from(self.reserved_string.is_some());
        for block in &self.individual {
            let ptr = block.object_ptr();
            // SAFETY: the stopped heap owns all initialized blocks until sweep.
            let (marked, young) = unsafe { (ptr.is_marked(), !ptr.is_old()) };
            live += usize::from(marked);
            promoted += usize::from(young && marked);
            allocated += usize::from(young);
        }
        self.metrics.census = [live, promoted, allocated];
    }

    pub(super) fn record_full(
        &mut self,
        before: usize,
        start: Instant,
        mark: Instant,
        sweep: Instant,
    ) {
        let end = Instant::now();
        let m = &mut self.metrics;
        let roots = m.roots_end.take().unwrap();
        let _ = writeln!(
            io::stderr().lock(),
            "GC,full,{},{},{},{},{},{},{},{},{},{},{}",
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
            self.classes.attached_bytes()
        );
        #[cfg(feature = "jit-dump")]
        {
            let [live, promoted, allocated] = m.census;
            let _ = writeln!(
                io::stderr().lock(),
                "GC_SURVIVORS,{live},{promoted},{allocated}"
            );
        }
    }
}
