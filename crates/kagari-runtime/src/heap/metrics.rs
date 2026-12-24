//! Diagnostic builds only. Timestamp before output. Census runs also enable
//! jit-dump and must never supply throughput, RSS or pause comparisons.

use std::{
    io::{self, Write},
    time::Instant,
};

use super::GcHeap;

#[cfg(feature = "jit-dump")]
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Metrics {
    pub(super) edges: usize,
    pub(super) revisited: usize,
    pub(super) roots: usize,
    pub(super) roots_end: Option<Instant>,
    #[cfg(feature = "jit-dump")]
    pub(super) previous: HashSet<usize>,
    #[cfg(feature = "jit-dump")]
    pub(super) allocated: usize,
}

impl GcHeap {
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
            // Only initialized survivors can reappear in the next full trace.
            // A reclaimed address can be reused after this snapshot.
            let mut survivors = HashSet::new();
            self.classes.check_occupancy(&mut survivors);
            if let Some((ptr, _)) = self.reserved_string {
                survivors.remove(&ptr.addr());
            }
            survivors.extend(
                self.individual
                    .iter()
                    .map(|block| block.object_ptr().addr()),
            );
            let fresh = survivors.difference(&m.previous).count();
            let _ = writeln!(
                io::stderr().lock(),
                "GC_SURVIVORS,{},{},{}",
                survivors.len(),
                fresh,
                m.allocated
            );
            m.previous = survivors;
        }
    }
}
