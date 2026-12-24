//! A stopped collection has one fallible discovery phase and one commit.
//! Neither allocation ages nor dirty records change during discovery.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
#[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;

#[cfg(feature = "gc-stats")]
use super::metrics::Metrics;
#[cfg(feature = "jit-dump")]
use super::page::SLOT_SIZES;
#[cfg(any(test, feature = "gc-stress"))]
use super::verify::Graph;
use super::{GcError, GcHeap, GcSlot, Marked, storage::GcPtr, weak::Retirement};

mod trace;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Collection {
    Minor,
    Full,
}

/// A collection commits storage. Other stops may only add tentative
/// discovery marks and retain old work until the next rooted poll.
#[derive(Clone, Copy)]
pub(super) enum Stop {
    Trace(Collection),
    Start(usize),
    Mark(usize),
    Remark,
    Drain,
    Finish,
}

impl Stop {
    fn collection(self) -> Option<Collection> {
        match self {
            Self::Trace(kind) => Some(kind),
            Self::Remark => Some(Collection::Minor),
            Self::Finish => Some(Collection::Full),
            Self::Start(_) | Self::Mark(_) | Self::Drain => None,
        }
    }

    fn scans_roots(self) -> bool {
        matches!(self, Self::Trace(_) | Self::Start(_) | Self::Remark)
    }
}

pub(super) enum Phase {
    Idle,
    Mark(Mark),
}

impl Phase {
    pub(super) fn marking(&self) -> bool {
        matches!(self, Self::Mark(_))
    }
}

#[derive(Default)]
pub(super) struct Mark {
    gray: Vec<GcPtr>,
    // Resume one nonmoving owner before popping any newly discovered work.
    cursor: Option<(GcPtr, usize)>,
    closures: u8,
}

impl Mark {
    fn drained(&self) -> bool {
        self.gray.is_empty() && self.cursor.is_none()
    }
}

const STEP_BYTES: usize = 128 * 1024;
const STEP_SLOTS: usize = 16 * 1024;
const MAX_CLOSURES: u8 = 2;

impl GcHeap {
    pub(super) fn update_threshold(&mut self) {
        let young = self.young_threshold();
        self.next_threshold = match self.phase {
            Phase::Idle => young,
            Phase::Mark(_) => young.min(self.live_bytes.saturating_add(STEP_BYTES)),
        };
    }

    fn stress_active(&self) -> bool {
        #[cfg(feature = "gc-stress")]
        {
            self.stress.is_some()
        }
        #[cfg(not(feature = "gc-stress"))]
        {
            false
        }
    }

    /// # Safety
    /// The actor has published all live roots at the pending allocation.
    /// No invocation may resume until all transactions in this poll finish.
    pub(crate) unsafe fn collect_due(
        &mut self,
        roots: &[GcSlot],
        upcoming: usize,
    ) -> Result<(), GcError> {
        if self.dirty.full_required || upcoming > self.max_live_bytes - self.live_bytes {
            return unsafe { self.collect(roots) };
        }

        let slots = if self.stress_active() { 1 } else { STEP_SLOTS };
        if self.phase.marking() {
            return unsafe { self.advance_mark(roots, upcoming, slots) };
        }

        let volume = self
            .major_retained
            .saturating_mul(4)
            .max(self.young_budget.saturating_mul(8));
        let due = self
            .since_major
            .saturating_add(self.live_bytes - self.baseline)
            >= volume;
        if due && !cfg!(feature = "gc-incremental") {
            return unsafe { self.collect(roots) };
        }
        // The first Minor commits independently, even if the following
        // root discovery or retirement reservation fails in this stop.
        unsafe { self.minor(roots) }?;
        let growth = self.major_retained.max(self.young_budget.saturating_mul(4));
        if due
            || self.live_bytes >= self.major_retained.saturating_add(growth)
            || self.stress_active()
        {
            if cfg!(feature = "gc-incremental") {
                unsafe { self.start_mark(roots, slots) }?;
            } else {
                unsafe { self.collect(roots) }?;
            }
        }
        Ok(())
    }

    // Every caller has published all roots and excluded a missing record.
    pub(super) unsafe fn minor(&mut self, roots: &[GcSlot]) -> Result<(), GcError> {
        unsafe { self.run_stop(roots, Stop::Trace(Collection::Minor), |_| {}) }
    }

    // SAFETY: the immediately preceding Minor left only old objects.
    // No writes, allocation or resumption may separate these transactions.
    pub(super) unsafe fn start_mark(
        &mut self,
        roots: &[GcSlot],
        slots: usize,
    ) -> Result<(), GcError> {
        debug_assert!(matches!(self.phase, Phase::Idle));
        debug_assert_eq!(self.live_bytes, self.baseline);
        self.phase = Phase::Mark(Mark::default());
        unsafe { self.run_stop(roots, Stop::Start(slots), |_| {}) }?;
        if let Phase::Mark(mark) = &self.phase
            && mark.drained()
        {
            // The starting Minor already closed this mutator interval.
            unsafe { self.run_stop(roots, Stop::Finish, |_| {}) }?;
        }
        Ok(())
    }

    // The only work allowed to cross a safepoint names old allocations.
    // Any old-to-young edge installed since the last stop has a record.
    pub(super) unsafe fn advance_mark(
        &mut self,
        roots: &[GcSlot],
        upcoming: usize,
        slots: usize,
    ) -> Result<(), GcError> {
        unsafe { self.run_stop(roots, Stop::Mark(slots), |_| {}) }?;
        let Phase::Mark(mark) = &self.phase else {
            unreachable!()
        };
        if !mark.drained() {
            if self.live_bytes.saturating_add(upcoming) >= self.young_threshold()
                || self.stress_active()
            {
                unsafe { self.minor(roots) }?;
            }
            return Ok(());
        }

        // Revisit roots and writes together. Do not clear records when
        // draining old work, even for parents already fully scanned.
        unsafe { self.run_stop(roots, Stop::Remark, |_| {}) }?;
        let Phase::Mark(mark) = &mut self.phase else {
            unreachable!()
        };
        if !mark.drained() {
            mark.closures += 1;
            if mark.closures < MAX_CLOSURES && self.max_live_bytes - self.live_bytes >= STEP_BYTES {
                return Ok(());
            }
            unsafe { self.run_stop(roots, Stop::Drain, |_| {}) }?;
        }
        unsafe { self.run_stop(roots, Stop::Finish, |_| {}) }
    }

    /// # Safety
    /// Each VM object root must point to its original live object in this heap
    /// or a leased immutable literal. The slice must cover all VM refs needed after
    /// this safepoint unless they are reachable through another root. Inactive
    /// or uninitialized bank entries must not be part of the slice. Call
    /// `collect_with_weak` instead if raw weak keys will be used after this GC.
    pub(crate) unsafe fn collect(&mut self, vm_roots: &[GcSlot]) -> Result<(), GcError> {
        // SAFETY: same safepoint contract as collect_with_weak.
        unsafe { self.collect_with_weak(vm_roots, |_| {}) }
    }

    /// Trace roots, then process weak entries while even unmarked objects are
    /// still readable. Only after the callback returns may storage be recycled.
    /// A finalizer panic is reported after sweep and quarantines the heap.
    ///
    /// # Safety
    /// `vm_roots` must satisfy `collect`'s safepoint contract. When invoked, the
    /// callback must prune all unmarked raw keys, even if collection ultimately
    /// reports a finalizer error. Every key must have been live when registered
    /// and survived every intervening sweep.
    pub(crate) unsafe fn collect_with_weak(
        &mut self,
        vm_roots: &[GcSlot],
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        // SAFETY: the complete current roots are stable until this full commit.
        unsafe { self.run_stop(vm_roots, Stop::Trace(Collection::Full), prune) }
    }

    // The caller publishes the same complete safepoint as collect_with_weak.
    // Only an explicit fresh trace may supply an external weak callback.
    unsafe fn run_stop(
        &mut self,
        vm: &[GcSlot],
        stop: Stop,
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        self.check_quarantine()?;
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let start = Instant::now();
        #[cfg(feature = "gc-stats")]
        let before = self.live_bytes;
        if matches!(stop, Stop::Trace(Collection::Full)) {
            if self.phase.marking() {
                self.abort(Collection::Full);
            }
        } else {
            debug_assert!(!self.dirty.full_required);
        }
        let collection = stop.collection();
        if collection.is_some() {
            self.roots.drain_releases();
            self.classes.commit_allocations();
        }
        #[cfg(feature = "gc-stats")]
        {
            self.metrics = Metrics::default();
            if let Some(kind) = collection {
                self.metrics.pages = self.classes.work_pages(kind);
                self.metrics.blocks = self.individual.len() - self.first_block(kind);
                self.metrics.parents = self.dirty.parents.len();
            }
        }

        let mut cycle = MarkCycle {
            heap: self,
            rollback: collection.unwrap_or(Collection::Full),
            finished: false,
            #[cfg(any(test, feature = "gc-stress"))]
            graph: None,
        };
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(kind) = collection {
            // Even a Native callback in the independent walk may unwind.
            cycle.graph = unsafe { cycle.heap.snapshot(vm, kind)? };
        }
        // SAFETY: every root and edge belongs to this stopped actor.
        if matches!(stop, Stop::Finish) {
            debug_assert!(matches!(&cycle.heap.phase, Phase::Mark(mark) if mark.drained()));
            debug_assert_eq!(cycle.heap.baseline, cycle.heap.live_bytes);
            debug_assert!(cycle.heap.dirty.parents.is_empty());
        } else {
            unsafe { trace::mark(cycle.heap, vm, stop)? };
        }
        #[cfg(feature = "jit-dump")]
        let vm_roots = if stop.scans_roots() { vm.len() } else { 0 };
        let Some(kind) = collection else {
            cycle.finished = true;
            cycle.heap.update_threshold();
            #[cfg(feature = "jit-dump")]
            jit_metrics::gc_stop(start, None, vm_roots);
            #[cfg(feature = "gc-stats")]
            cycle.heap.record_stop(stop, before, start, None);
            return Ok(());
        };

        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let marked_at = Instant::now();
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = &cycle.graph {
            // SAFETY: no detachment or reuse is permitted before commit.
            unsafe { graph.check_decision() };
        }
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
        if kind == Collection::Full {
            cycle.heap.phase = Phase::Idle;
        }
        cycle.heap.sweep(kind);
        cycle.heap.baseline = cycle.heap.live_bytes;
        cycle.heap.update_threshold();
        #[cfg(feature = "gc-stress")]
        if kind == Collection::Minor
            && let Some(stress) = &mut cycle.heap.stress
        {
            stress.committed_minor(cycle.heap.phase.marking());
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
        jit_metrics::gc_stop(start, Some((marked_at, sweep)), vm_roots);
        #[cfg(feature = "gc-stats")]
        cycle
            .heap
            .record_stop(stop, before, start, Some((marked_at, sweep)));
        drops.finish();
        cycle.heap.check_quarantine()
    }

    fn abort(&mut self, kind: Collection) {
        // A failed interleaved Minor may have enqueued old targets.
        // Discard the whole attempt, retaining earlier committed ages.
        let kind = if self.phase.marking() {
            self.phase = Phase::Idle;
            self.update_threshold();
            Collection::Full
        } else {
            kind
        };
        self.classes.clear_marks(kind);
        if kind == Collection::Full {
            self.literals.clear_marks();
            self.callables.clear_marks();
        }
        let start = self.first_block(kind);
        for block in &self.individual[start..] {
            // SAFETY: no reclamation takes place on an aborted trace.
            unsafe { block.object_ptr().clear_individual_mark() };
        }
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
        let marking = self.phase.marking();
        let small = self.classes.sweep(
            kind,
            self.pool.as_ref(),
            self.reserved_string,
            allocated.min(self.young_budget),
            marking,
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
            let Some(_cleared) =
                (unsafe { block.object_ptr().sweep_individual(reset_cards, marking) })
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
    rollback: Collection,
    finished: bool,
    #[cfg(any(test, feature = "gc-stress"))]
    graph: Option<Graph>,
}

impl Drop for MarkCycle<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.heap.abort(self.rollback);
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = &self.graph {
            graph.check_rollback(self.heap);
        }
    }
}
