//! A stopped collection has one fallible discovery phase and one commit.
//! Neither allocation ages nor dirty records change during discovery.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
#[cfg(test)]
use std::mem;
#[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;

#[cfg(feature = "gc-stats")]
use super::metrics::Metrics;
#[cfg(feature = "jit-dump")]
use super::page::SLOT_SIZES;
#[cfg(any(test, feature = "gc-stress"))]
use super::verify::Graph;
use super::{
    GcError, GcHeap, GcSlot, Marked,
    callables::CallableTable,
    storage::{GcPtr, arrays::CARD_SLOTS},
    strings::LoadedLiterals,
    weak::Retirement,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Collection {
    Minor,
    Full,
}

impl GcHeap {
    /// # Safety
    /// The actor has published its current frames and initialized roots.
    /// Only a full trace can service an external weak callback or recover
    /// a missed post-store record.
    pub(super) unsafe fn run_collection(
        &mut self,
        vm: &[GcSlot],
        kind: Collection,
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        self.check_quarantine()?;
        debug_assert!(kind == Collection::Full || !self.dirty.full_required);
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let start = Instant::now();
        #[cfg(feature = "gc-stats")]
        let before = self.live_bytes;
        self.roots.drain_releases();
        self.classes.commit_allocations();
        #[cfg(feature = "gc-stats")]
        {
            self.metrics = Metrics {
                pages: self.classes.work_pages(kind),
                blocks: self.individual.len() - self.first_block(kind),
                parents: self.dirty.parents.len(),
                ..Metrics::default()
            };
        }
        #[cfg(any(test, feature = "gc-stress"))]
        // SAFETY: the same published roots and stopped heap as the trace.
        let graph = unsafe { self.snapshot(vm, kind)? };
        let mut cycle = MarkCycle {
            heap: self,
            kind,
            finished: false,
            #[cfg(any(test, feature = "gc-stress"))]
            graph,
        };
        // SAFETY: all inputs belong to this paused heap or an attached literal lease.
        unsafe { cycle.mark(vm)? };
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let marked_at = Instant::now();

        let mut retired = Retirement::prepare(cycle.heap, kind)?;
        let marked = Marked { heap: cycle.heap };
        prune(&marked);
        // No fallible work or uncontained user callback remains. Never
        // reenter precommit rollback once a raw owner has been detached.
        cycle.finished = true;
        // SAFETY: all applicable marks are complete. No reuse until sweep.
        unsafe { marked.detach(kind, &mut retired) };
        cycle.heap.quarantined = cycle.heap.finalize_native(Some(kind));
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let sweep = Instant::now();
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        cycle.heap.census(kind);
        cycle.heap.sweep(kind);
        cycle.heap.baseline = cycle.heap.live_bytes;
        cycle.heap.update_threshold();
        #[cfg(feature = "gc-stress")]
        if kind == Collection::Minor
            && let Some(stress) = &mut cycle.heap.stress
        {
            stress.committed_minor();
        }
        let drops = retired.release();
        // Last code owners have now let go of any attached literal tables.
        if kind == Collection::Full {
            cycle.heap.literals.sweep();
        }
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = cycle.graph.take() {
            // SAFETY: no allocation or address reuse since the snapshot.
            unsafe { graph.check(cycle.heap) };
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::collected(start, marked_at, sweep, vm.len());
        #[cfg(feature = "gc-stats")]
        cycle
            .heap
            .record_stop(kind, before, start, marked_at, sweep);
        drops.finish();
        cycle.heap.check_quarantine()
    }

    fn first_block(&self, kind: Collection) -> usize {
        match kind {
            Collection::Minor => self.old_individual,
            Collection::Full => 0,
        }
    }

    fn sweep(&mut self, kind: Collection) {
        let allocated = self.live_bytes - self.baseline;
        if kind == Collection::Minor {
            self.since_major = self.since_major.saturating_add(allocated);
        }
        self.dirty.consume(kind);
        #[cfg(feature = "gc-stats")]
        {
            // Minor consumes every inspected table. A full stop only
            // clears card bytes in surviving individual storage below.
            self.metrics.cleared = self.metrics.cards;
        }
        let small = self.classes.sweep(
            kind,
            self.pool.as_ref(),
            self.reserved_string,
            allocated.min(self.young_budget),
        );
        self.live_bytes -= small;
        let first = self.first_block(kind);
        #[cfg(feature = "jit-dump")]
        if kind == Collection::Full {
            self.old_block_bytes = 0;
        }
        let reset_cards = self.dirty.full_required;
        let removed = self.individual.extract_if(first.., |block| {
            // SAFETY: this entry owns one initialized individual object.
            let Some(_cleared) = (unsafe { block.object_ptr().sweep_individual(reset_cards) })
            else {
                return true;
            };
            #[cfg(feature = "jit-dump")]
            {
                self.old_block_bytes += block.size();
            }
            #[cfg(feature = "gc-stats")]
            {
                self.metrics.cleared += _cleared;
            }
            false
        });
        for block in removed {
            self.live_bytes -= block.size();
        }
        self.old_individual = self.individual.len();
        // The log is empty. A mutation burst can leave its buffer larger
        // than the entire surviving graph. Release it without reallocating.
        if self.dirty.parents.capacity() > self.live_bytes / size_of::<GcPtr>() {
            self.dirty.parents = Vec::new();
        }
        if kind == Collection::Full {
            self.dirty.full_required = false;
            self.major_retained = self.live_bytes;
            self.since_major = 0;
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::retained(
            self.live_bytes,
            self.reserved_string
                .map_or(0, |(_, class)| SLOT_SIZES[class]),
            self.classes.attached_bytes() + self.old_block_bytes,
        );
    }
}

impl Marked<'_> {
    unsafe fn detach(self, kind: Collection, retired: &mut Retirement) {
        // SAFETY: every raw key is valid until this commit reclaims storage.
        unsafe {
            self.heap.callables.prune(kind, retired);
            self.heap
                .futures
                .prune(kind, |future| retired.futures.push(future));
            self.heap.structure_origins.prune(kind);
        }
    }
}

struct MarkCycle<'a> {
    heap: &'a mut GcHeap,
    kind: Collection,
    finished: bool,
    #[cfg(any(test, feature = "gc-stress"))]
    graph: Option<Graph>,
}

impl MarkCycle<'_> {
    unsafe fn mark(&mut self, vm: &[GcSlot]) -> Result<(), GcError> {
        let h = &mut *self.heap;
        let mut trace = Trace {
            kind: self.kind,
            gray: Vec::new(),
            callables: &mut h.callables,
            literals: &mut h.literals,
            #[cfg(test)]
            fail_growth: mem::take(&mut h.fail_mark_growth),
            #[cfg(feature = "gc-stats")]
            metrics: &mut h.metrics,
            #[cfg(feature = "jit-dump")]
            counts: [0; 2],
        };
        let roots = vm
            .iter()
            .chain(&h.scoped)
            .chain(&h.static_roots)
            .copied()
            .chain(h.roots.slots());
        for slot in roots {
            #[cfg(feature = "gc-stats")]
            {
                trace.metrics.roots += 1;
            }
            if let Some(ptr) = slot.ptr() {
                // SAFETY: registered or published root of this stopped actor.
                unsafe { trace.discover(ptr)? };
            }
        }
        #[cfg(feature = "gc-stats")]
        {
            trace.metrics.roots_end = Some(Instant::now());
        }
        if self.kind == Collection::Minor {
            for &parent in &h.dirty.parents {
                // SAFETY: even an unreachable old parent survives every Minor.
                unsafe { trace.dirty(parent)? };
            }
        }
        while let Some(ptr) = trace.gray.pop() {
            // SAFETY: every queued allocation remains readable until commit.
            unsafe { trace.scan(ptr)? };
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::traced(trace.counts[0], trace.counts[1]);
        Ok(())
    }
}

impl Drop for MarkCycle<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.heap.classes.clear_marks(self.kind);
        if self.kind == Collection::Full {
            self.heap.literals.clear_marks();
            self.heap.callables.clear_marks();
        }
        let start = self.heap.first_block(self.kind);
        for block in &self.heap.individual[start..] {
            // SAFETY: no reclamation takes place on an aborted trace.
            unsafe { block.object_ptr().clear_individual_mark() };
        }
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = &self.graph {
            graph.check_rollback(self.heap);
        }
    }
}

struct Trace<'a> {
    kind: Collection,
    gray: Vec<GcPtr>,
    callables: &'a mut CallableTable,
    literals: &'a mut LoadedLiterals,
    #[cfg(test)]
    fail_growth: bool,
    #[cfg(feature = "gc-stats")]
    metrics: &'a mut Metrics,
    #[cfg(feature = "jit-dump")]
    counts: [usize; 2],
}

impl Trace<'_> {
    #[inline(always)]
    unsafe fn discover(&mut self, ptr: GcPtr) -> Result<(), GcError> {
        // SAFETY: inspect immutable leaves before age or page geometry.
        if unsafe { ptr.is_immortal() } {
            if self.kind == Collection::Full {
                self.literals.mark(ptr);
            }
            return Ok(());
        }
        if self.kind == Collection::Minor && unsafe { ptr.is_old() } {
            return Ok(());
        }
        let bindings = (self.kind == Collection::Full).then_some(&mut *self.callables);
        // SAFETY: this is a live managed slot in the selected generation.
        if unsafe { ptr.mark(bindings) } {
            #[cfg(test)]
            if mem::take(&mut self.fail_growth) {
                return Err(GcError::AllocationFailure);
            }
            self.gray
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            self.gray.push(ptr);
        }
        Ok(())
    }

    #[inline]
    unsafe fn edges(&mut self, _parent: GcPtr, edges: &[GcSlot]) -> Result<(), GcError> {
        #[cfg(feature = "jit-dump")]
        {
            self.counts[1] += edges.len();
        }
        #[cfg(feature = "gc-stats")]
        {
            self.metrics.edges += edges.len();
            #[cfg(feature = "jit-dump")]
            if unsafe { _parent.is_old() } {
                self.metrics.revisited += edges.len();
            }
        }
        for edge in edges.iter().copied().filter_map(GcSlot::ptr) {
            // SAFETY: the initialized tail contains only admitted edges.
            unsafe { self.discover(edge)? };
        }
        Ok(())
    }

    unsafe fn scan(&mut self, ptr: GcPtr) -> Result<(), GcError> {
        #[cfg(feature = "jit-dump")]
        {
            self.counts[0] += 1;
        }
        // SAFETY: the visitor borrows only the tail or Native projection.
        unsafe { ptr.visit_edges(&mut |edges| self.edges(ptr, edges)) }
    }

    unsafe fn dirty(&mut self, parent: GcPtr) -> Result<(), GcError> {
        // SAFETY: the queue pins a live old parent through this stop.
        let Some(cards) = (unsafe { parent.card_bytes() }) else {
            return unsafe { self.scan(parent) };
        };
        #[cfg(feature = "gc-stats")]
        {
            self.metrics.cards += cards.len();
        }
        // SAFETY: the card projection establishes the reference tail.
        // The final chunk ends at the physical extent. No reset until commit.
        let slots = unsafe { parent.refs() };
        // Match clean runs without constructing a second dirty index.
        // The final partial group always uses the exact byte/slot extents.
        const GROUP: usize = 64;
        for (group, values) in cards.chunks(GROUP).zip(slots.chunks(GROUP * CARD_SLOTS)) {
            if group == [0; GROUP] {
                continue;
            }
            for (&dirty, edges) in group.iter().zip(values.chunks(CARD_SLOTS)) {
                if dirty != 0 {
                    #[cfg(feature = "gc-stats")]
                    {
                        self.metrics.dirty_cards += 1;
                    }
                    unsafe { self.edges(parent, edges)? };
                }
            }
        }
        Ok(())
    }
}
