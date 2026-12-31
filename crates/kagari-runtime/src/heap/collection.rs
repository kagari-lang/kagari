//! A stopped collection has one fallible discovery phase and one commit.
//! Neither allocation ages nor dirty records change during discovery.

use std::ops::Range;

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
#[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;

#[cfg(not(test))]
use super::MAJOR_FLOOR;
#[cfg(any(test, feature = "gc-stress"))]
use super::verify::Graph;
use super::{
    GcError, GcHeap, Marked,
    roots::RootProvider,
    weak::{Releases, Retirement},
};
#[cfg(feature = "gc-stats")]
use super::{metrics::Metrics, roots::MachineWalk};

mod sweep;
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
    Sweep(usize),
    RecoverSweep(usize),
    DrainSweep,
}

impl Stop {
    pub(super) fn collection(self) -> Option<Collection> {
        match self {
            Self::Trace(kind) => Some(kind),
            Self::Remark => Some(Collection::Minor),
            Self::Finish => Some(Collection::Full),
            Self::Start(_)
            | Self::Mark(_)
            | Self::Drain
            | Self::Sweep(_)
            | Self::RecoverSweep(_)
            | Self::DrainSweep => None,
        }
    }

    fn scans_roots(self) -> bool {
        matches!(self, Self::Trace(_) | Self::Start(_) | Self::Remark)
    }
}

pub(super) enum Phase {
    Idle,
    Mark(Mark),
    Sweep { blocks: usize },
}

impl Phase {
    #[cfg(any(
        test,
        feature = "gc-stress",
        all(feature = "jit-dump", feature = "gc-stats")
    ))]
    pub(super) fn frozen_blocks(&self) -> usize {
        match self {
            Self::Sweep { blocks } => *blocks,
            _ => 0,
        }
    }

    pub(super) fn sweeping(&self) -> bool {
        matches!(self, Self::Sweep { .. })
    }

    pub(super) fn marking(&self) -> bool {
        matches!(self, Self::Mark(_))
    }
}

#[derive(Default)]
pub(super) struct Mark {
    // A physical cursor only. Reuse and extension introduce a fresh
    // lease, which the next Minor also visits, even behind this cursor.
    external: Range<usize>,
    work: trace::Worklist,
    reopened: bool,
    pressure_minor: bool,
}

impl Mark {
    fn drained(&self) -> bool {
        self.external.is_empty() && self.work.is_empty()
    }
}

const STEP_BYTES: usize = 256 * 1024;
const STEP_SLOTS: usize = 48 * 1024;
const STEP_OWNERS: usize = 2048;
// A bulk allocation can cover many ordinary safepoints. Charge one
// additional old slot per 16 excess bytes, in whole slices.
const CATCH_UP: usize = 16 * STEP_SLOTS;

fn step_credit(steps: usize) -> usize {
    match steps {
        0 => 0,
        n => STEP_BYTES.saturating_add((n - 1) * CATCH_UP),
    }
}

impl GcHeap {
    #[cfg(test)]
    pub(super) fn update_threshold(&mut self) {
        self.publish_threshold(0, STEP_BYTES);
    }

    // Only the completed poll grants credit. At each storage commit rebase
    // outstanding work first, even if a subsequent release unwinds.
    fn publish_threshold(&mut self, debt: usize, credit: usize) {
        let next = if matches!(self.phase, Phase::Idle) {
            usize::MAX
        } else if credit >= debt {
            self.live_bytes.saturating_add(credit - debt)
        } else {
            self.live_bytes.saturating_sub(debt - credit)
        };
        self.next_threshold = self.young_threshold().min(next);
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
    /// `roots` must satisfy `collect`'s safepoint contract for every transaction
    /// in this poll, including a fresh full trace after a committed Minor.
    pub(crate) unsafe fn collect_due(
        &mut self,
        roots: &dyn RootProvider,
        upcoming: usize,
    ) -> Result<(), GcError> {
        if self.dirty.full_required {
            return unsafe { self.collect(roots) };
        }
        if upcoming > self.max_live_bytes - self.live_bytes {
            return unsafe { self.recover_space(roots, upcoming) };
        }
        // The upcoming allocation can still fail. Repay only the excess
        // already committed past the last wakeup. A fixed maximum lets
        // a series of large replacements outrun every marking step.
        let stress = self.stress_active();
        let debt = if matches!(self.phase, Phase::Idle) || stress {
            0
        } else {
            self.live_bytes.saturating_sub(self.next_threshold)
        };
        // CATCH_UP is a multiple of both work budgets. Even a full
        // address space of debt fits in these smaller work units.
        let steps = 1 + debt / CATCH_UP;
        let slots = if stress { 1 } else { steps * STEP_SLOTS };
        let sweeping = self.phase.sweeping();
        let consumed = match self.phase {
            Phase::Idle => unsafe { self.start_due(roots, slots)? },
            Phase::Mark(_) => unsafe { self.advance_mark(roots, upcoming, slots)? },
            Phase::Sweep { .. } => {
                if self.young_due(upcoming) {
                    unsafe { self.minor(roots)? };
                }
                0
            }
        };

        // Each catch-up step pays for CATCH_UP committed bytes. Carry
        // the remainder until it is covered by a normal step.
        let mut credit = step_credit(steps);
        // Reopen holes immediately on a normal finish. Stress deliberately
        // leaves every phase boundary available for the next mutation.
        if self.phase.sweeping() && (sweeping || !stress) {
            // A partial old step counts once. Even with no unused steps
            // reopen one slice, without increasing the poll's total credit.
            let marked = consumed.div_ceil(STEP_SLOTS);
            let owners = if stress {
                1
            } else {
                (steps - marked).max(1) * STEP_OWNERS
            };
            let bytes = unsafe { self.sweep_stop(roots, Stop::Sweep(owners))? };
            // Individual blocks can be much smaller than a page. Grant
            // allocation only in proportion to the storage just examined.
            credit = credit.min(step_credit(marked).saturating_add(bytes / 4));
        }
        self.publish_threshold(debt, credit);
        #[cfg(feature = "gc-stats")]
        self.record_pace(debt, steps, credit);
        Ok(())
    }

    // SAFETY: a rooted poll with a complete write log.
    unsafe fn recover_space(
        &mut self,
        roots: &dyn RootProvider,
        upcoming: usize,
    ) -> Result<(), GcError> {
        if self.phase.sweeping() {
            unsafe { self.sweep_stop(roots, Stop::RecoverSweep(upcoming))? };
            if upcoming <= self.max_live_bytes - self.live_bytes {
                // Reclamation alone cannot satisfy a stress request to
                // trace the roots published at this poll.
                if self.stress_active() {
                    return unsafe { self.minor(roots) };
                }
                return Ok(());
            }
        }
        // With less headroom than one young interval, repeated small
        // allocations could otherwise force a full trace on every fill.
        // A Minor retains at least the baseline and at most the live charge.
        let can_try_minor = match &self.phase {
            Phase::Idle => !self.major_due(),
            Phase::Mark(mark) => !mark.pressure_minor,
            Phase::Sweep { .. } => unreachable!(),
        };
        if can_try_minor && upcoming <= self.max_live_bytes - self.baseline {
            if let Phase::Mark(mark) = &mut self.phase {
                // Discovery by this Minor cannot earn another shortcut.
                mark.pressure_minor = true;
            }
            unsafe { self.minor(roots) }?;
            if upcoming <= self.max_live_bytes - self.live_bytes {
                return Ok(());
            }
        }
        // A dead old parent may have retained the only reclaimable child.
        unsafe { self.collect(roots) }
    }

    // SAFETY: a rooted poll from Idle, with room for the allocation.
    unsafe fn start_due(
        &mut self,
        roots: &dyn RootProvider,
        slots: usize,
    ) -> Result<usize, GcError> {
        // The first Minor commits independently, even if the following
        // root discovery or retirement reservation fails. Its allocation
        // volume includes everything just reclaimed.
        unsafe { self.minor(roots) }?;
        if self.major_due() {
            return unsafe { self.start_mark(roots, slots) };
        }
        Ok(0)
    }

    // In Idle the young delta is zero just after a Minor. Before a
    // pressure retry use the upper bound where every young slot survives.
    fn major_due(&self) -> bool {
        // Leave room for promotions while marking the previous cohort.
        #[cfg(test)]
        let minimum = self.major_floor;
        #[cfg(not(test))]
        let minimum = MAJOR_FLOOR;
        let volume = self.major_retained.saturating_mul(4).max(minimum);
        let growth = (self.major_retained / 2).max(minimum);
        self.since_major
            .saturating_add(self.live_bytes - self.baseline)
            >= volume
            || self.live_bytes - self.major_retained >= growth
            || self.stress_active()
    }

    fn young_due(&self, upcoming: usize) -> bool {
        self.live_bytes.saturating_add(upcoming) >= self.young_threshold() || self.stress_active()
    }

    // Every caller has published all roots and excluded a missing record.
    pub(super) unsafe fn minor(&mut self, roots: &dyn RootProvider) -> Result<(), GcError> {
        unsafe { self.run_stop(roots, Stop::Trace(Collection::Minor), |_| {}) }.map(|_| ())
    }

    // SAFETY: the immediately preceding Minor left only old objects.
    // No writes, allocation or resumption may separate these transactions.
    pub(super) unsafe fn start_mark(
        &mut self,
        roots: &dyn RootProvider,
        slots: usize,
    ) -> Result<usize, GcError> {
        debug_assert!(matches!(self.phase, Phase::Idle));
        debug_assert_eq!(self.live_bytes, self.baseline);
        self.phase = Phase::Mark(Mark {
            external: self.roots.extent(),
            ..Mark::default()
        });
        let consumed = unsafe { self.run_stop(roots, Stop::Start(slots), |_| {}) }?;
        if let Phase::Mark(mark) = &self.phase
            && mark.drained()
        {
            // The starting Minor already closed this mutator interval.
            unsafe { self.run_stop(roots, Stop::Finish, |_| {}) }?;
        }
        Ok(consumed)
    }

    // The only work allowed to cross a safepoint names old allocations.
    // Any old-to-young edge installed since the last stop has a record.
    pub(super) unsafe fn advance_mark(
        &mut self,
        roots: &dyn RootProvider,
        upcoming: usize,
        slots: usize,
    ) -> Result<usize, GcError> {
        let consumed = unsafe { self.run_stop(roots, Stop::Mark(slots), |_| {}) }?;
        let Phase::Mark(mark) = &mut self.phase else {
            unreachable!()
        };
        if consumed != 0 {
            mark.pressure_minor = false;
        }
        if !mark.drained() {
            if self.young_due(upcoming) {
                unsafe { self.minor(roots) }?;
            }
            return Ok(consumed);
        }

        // Revisit roots and writes together. Do not clear records when
        // draining old work, even for parents already fully scanned.
        unsafe { self.run_stop(roots, Stop::Remark, |_| {}) }?;
        let Phase::Mark(mark) = &mut self.phase else {
            unreachable!()
        };
        if !mark.drained() {
            // Reopen Mark at most once, while a full step still fits.
            if !mark.reopened && self.max_live_bytes - self.live_bytes >= STEP_BYTES {
                mark.reopened = true;
                return Ok(consumed);
            }
            unsafe { self.run_stop(roots, Stop::Drain, |_| {}) }?;
        }
        unsafe { self.run_stop(roots, Stop::Finish, |_| {}) }?;
        Ok(consumed)
    }

    /// # Safety
    /// On every pass, publish the same complete live execution roots, excluding
    /// inactive and uninitialized homes. Each object slot must name its original
    /// live object in this heap or a leased immutable literal. The actor must
    /// remain stopped through the last visit. Use `collect_with_weak` instead
    /// if raw weak keys will be used after this GC.
    pub(crate) unsafe fn collect(&mut self, roots: &dyn RootProvider) -> Result<(), GcError> {
        // SAFETY: same safepoint contract as collect_with_weak.
        unsafe { self.collect_with_weak(roots, |_| {}) }
    }

    /// # Safety
    /// The actor must be stopped between drives with every live edge
    /// registered and no external weak keys requiring a prune callback.
    pub(crate) unsafe fn collect_idle(&mut self) -> Result<(), GcError> {
        // SAFETY: there are no additional execution roots at this boundary.
        unsafe { self.collect(&[]) }?;
        // A successful fresh Full published every active word, drained any
        // frozen owners and discarded all cursors. No mutator ran since.
        debug_assert!(matches!(self.phase, Phase::Idle));
        self.classes.release_spares_after_full();
        self.roots.reset_idle();
        #[cfg(feature = "jit-dump")]
        self.record_storage(false);
        Ok(())
    }

    /// Complete any committed sweep before tracing fresh roots. Process
    /// weak entries before recycling anything selected by this new trace.
    /// A finalizer panic is reported after sweep and quarantines the heap.
    ///
    /// # Safety
    /// `roots` must satisfy `collect`'s safepoint contract. When invoked, the
    /// callback must prune all unmarked raw keys, even if collection ultimately
    /// reports a finalizer error. Every key must have been live when registered
    /// and survived every intervening liveness commit. A dead key is already
    /// invalid even if its physical storage is still awaiting sweep.
    pub(crate) unsafe fn collect_with_weak(
        &mut self,
        roots: &dyn RootProvider,
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        // SAFETY: the complete current roots are stable through both stops.
        if self.phase.sweeping() {
            unsafe { self.sweep_stop(roots, Stop::DrainSweep)? };
        }
        unsafe { self.run_stop(roots, Stop::Trace(Collection::Full), prune) }.map(|_| ())
    }

    // The caller publishes the same complete safepoint as collect_with_weak.
    // Only an explicit fresh trace may supply an external weak callback.
    // Return the old slot budget spent by Start or Mark. Unsliced work
    // (including a forced Drain) earns no discretionary steps.
    unsafe fn run_stop(
        &mut self,
        roots: &dyn RootProvider,
        stop: Stop,
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<usize, GcError> {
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
        // Start and Finish share the preceding Minor's publication. A
        // later last drop stays queued until insertion or a fresh trace.
        if matches!(stop, Stop::Trace(_) | Stop::Remark) {
            self.roots.drain_releases();
            self.classes.commit_allocations();
        }
        #[cfg(feature = "gc-stats")]
        {
            self.metrics = Metrics::default();
            if let Some(kind) = collection
                && !matches!(stop, Stop::Finish)
            {
                self.metrics.pages = self.classes.work_pages(kind);
                self.metrics.blocks = self.individual.len() - self.first_block(kind);
                self.metrics.parents = self.dirty.parents.len();
            }
        }

        let mut cycle = MarkCycle {
            heap: self,
            rollback: Some(collection.unwrap_or(Collection::Full)),
            #[cfg(any(test, feature = "gc-stress"))]
            graph: None,
        };
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(kind) = collection {
            // Even a Native callback in the independent walk may unwind.
            cycle.graph = unsafe { cycle.heap.snapshot(roots, kind)? };
        }
        #[cfg(feature = "gc-stats")]
        let _ = MachineWalk::take();
        // SAFETY: every root and edge belongs to this stopped actor.
        let (_vm_roots, consumed) = if matches!(stop, Stop::Finish) {
            debug_assert!(matches!(&cycle.heap.phase, Phase::Mark(mark) if mark.drained()));
            debug_assert_eq!(cycle.heap.baseline, cycle.heap.live_bytes);
            debug_assert!(cycle.heap.dirty.parents.is_empty());
            (0, 0)
        } else {
            unsafe { trace::mark(cycle.heap, roots, stop)? }
        };
        let Some(kind) = collection else {
            cycle.rollback = None;
            #[cfg(feature = "jit-dump")]
            jit_metrics::gc_stop(start, None, _vm_roots);
            #[cfg(feature = "gc-stats")]
            cycle.heap.record_stop(stop, before, start, None);
            return Ok(consumed);
        };

        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = &cycle.graph {
            // SAFETY: no detachment or reuse is permitted before commit.
            unsafe { graph.check_decision() };
        }
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let marked_at = Instant::now();
        let mut retired = Retirement::prepare(cycle.heap, kind)?;
        let marked = Marked { heap: cycle.heap };
        prune(&marked);
        // No fallible work or uncontained user callback remains. Never
        // reenter precommit rollback once a raw owner has been detached.
        cycle.rollback = None;
        // SAFETY: all applicable marks are complete. No reuse until sweep.
        unsafe { marked.detach(kind, &mut retired) };
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        let (registered, native) = (cycle.heap.finalizers.len(), Instant::now());
        cycle.heap.quarantined = cycle.heap.finalize_native(Some(kind));
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let sweep = Instant::now();
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        {
            let detail = &mut cycle.heap.metrics.detail;
            detail.finalize = sweep - native;
            detail.detached = [
                registered - cycle.heap.finalizers.len(),
                retired.leases.len(),
                retired.futures.len(),
            ];
            cycle.heap.census(kind);
        }
        cycle.heap.commit_storage(kind, stop);
        #[cfg(feature = "gc-stress")]
        if kind == Collection::Minor
            && let Some(stress) = &mut cycle.heap.stress
        {
            stress.committed_minor(cycle.heap.phase.marking(), cycle.heap.phase.sweeping());
        }
        let mut drops = Releases::default();
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        let release = Instant::now();
        retired.release(&mut drops);
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        {
            cycle.heap.metrics.detail.retire = release.elapsed();
        }
        // Last code owners have now let go of any attached literal tables.
        if kind == Collection::Full {
            #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
            let start = Instant::now();
            cycle.heap.literals.sweep();
            #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
            {
                cycle.heap.metrics.detail.literals = start.elapsed();
            }
        }
        if cycle.heap.quarantined {
            // Complete mandatory cleanup before even a diagnostic
            // reinspection can invoke a fallible Native tracer.
            cycle.heap.finish_quarantine();
        }
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = cycle.graph.take() {
            // A second unwind from a Native tracer must not displace
            // the first release failure or drop its payload during unwind.
            // SAFETY: no allocation or address reuse since the snapshot.
            drops.capture(|| unsafe { graph.check(cycle.heap, stop) });
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::gc_stop(start, Some((marked_at, sweep)), _vm_roots);
        #[cfg(feature = "gc-stats")]
        cycle
            .heap
            .record_stop(stop, before, start, Some((marked_at, sweep)));
        drops.finish();
        cycle.heap.check_quarantine()?;
        Ok(consumed)
    }

    fn abort(&mut self, kind: Collection) {
        // A failed interleaved Minor may have enqueued old targets.
        // Discard the whole attempt, retaining earlier committed ages.
        let kind = if self.phase.marking() {
            self.phase = Phase::Idle;
            self.publish_threshold(0, 0);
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
    rollback: Option<Collection>,
    #[cfg(any(test, feature = "gc-stress"))]
    graph: Option<Graph>,
}

impl Drop for MarkCycle<'_> {
    fn drop(&mut self) {
        let Some(kind) = self.rollback else { return };
        #[cfg(feature = "gc-stats")]
        let _ = MachineWalk::take();
        self.heap.abort(kind);
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = &self.graph {
            graph.check_rollback(self.heap);
        }
    }
}
