//! Discovery and edge traversal for one stopped actor. Ages and flags
//! cannot change under this walk, except for the collector's mark bit.

#[cfg(test)]
use std::mem;
#[cfg(feature = "gc-stats")]
use std::time::Instant;

#[cfg(feature = "gc-stats")]
use crate::heap::metrics::Metrics;
use crate::heap::{
    GcError, GcHeap, GcSlot,
    callables::CallableTable,
    roots::RootProvider,
    storage::{GcPtr, arrays::CARD_SLOTS},
    strings::LoadedLiterals,
};
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;

use super::{Collection, Phase, Stop};

// Suspended owners cost an extra index. Ordinary discoveries only
// need an address. Drain children before resuming a wide owner, even
// in a synchronous trace under hard memory pressure.
#[derive(Default)]
pub(super) struct Worklist {
    gray: Vec<GcPtr>,
    tails: Vec<(GcPtr, usize)>,
}

impl Worklist {
    pub(super) fn is_empty(&self) -> bool {
        self.gray.is_empty() && self.tails.is_empty()
    }

    fn pop(&mut self) -> Option<(GcPtr, usize)> {
        self.gray
            .pop()
            .map(|ptr| (ptr, 0))
            .or_else(|| self.tails.pop())
    }
}

enum Scope<'a> {
    Full,
    Young,
    YoungDuringMark(&'a mut Vec<GcPtr>),
    Old,
}

struct Trace<'a> {
    scope: Scope<'a>,
    work: &'a mut Worklist,
    callables: &'a mut CallableTable,
    literals: &'a mut LoadedLiterals,
    #[cfg(test)]
    fail_growth: &'a mut bool,
    #[cfg(feature = "gc-stats")]
    metrics: &'a mut Metrics,
    #[cfg(feature = "jit-dump")]
    counts: [usize; 2],
}

// The caller has stopped an actor with complete roots and owns rollback.
// A local stack always drains before a commit. Only old work can persist.
pub(super) unsafe fn mark(
    h: &mut GcHeap,
    roots: &dyn RootProvider,
    stop: Stop,
) -> Result<(usize, usize), GcError> {
    #[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
    if let Phase::Mark(mark) = &h.phase {
        h.metrics.detail.gray = mark.work.gray.len();
        h.metrics.detail.tails = mark.work.tails.len();
    }
    let mut local = Worklist::default();
    let mut current = 0..0;
    let mut external = &mut current;
    let (scope, work, mut budget) = match stop {
        Stop::Trace(Collection::Full) => {
            *external = h.roots.extent();
            (Scope::Full, &mut local, None)
        }
        Stop::Trace(Collection::Minor) | Stop::Remark => {
            *external = h.roots.recent();
            let scope = match &mut h.phase {
                Phase::Mark(mark) => Scope::YoungDuringMark(&mut mark.work.gray),
                Phase::Idle | Phase::Sweep { .. } => Scope::Young,
            };
            (scope, &mut local, None)
        }
        Stop::Start(slots) | Stop::Mark(slots) => {
            let Phase::Mark(mark) = &mut h.phase else {
                unreachable!()
            };
            // Do not accumulate a wide queue of handles' children.
            // Finish previous work before opening another root interval.
            if mark.work.is_empty() {
                external = &mut mark.external;
            }
            (Scope::Old, &mut mark.work, Some(slots))
        }
        Stop::Drain => {
            let Phase::Mark(mark) = &mut h.phase else {
                unreachable!()
            };
            // A closing check follows an empty worklist. It can only
            // have added previously undiscovered objects.
            debug_assert!(mark.work.tails.is_empty());
            (Scope::Old, &mut mark.work, None)
        }
        Stop::Finish | Stop::Sweep(_) | Stop::RecoverSweep(_) | Stop::DrainSweep => unreachable!(),
    };
    let mut trace = Trace {
        scope,
        work,
        callables: &mut h.callables,
        literals: &mut h.literals,
        #[cfg(test)]
        fail_growth: &mut h.fail_mark_growth,
        #[cfg(feature = "gc-stats")]
        metrics: &mut h.metrics,
        #[cfg(feature = "jit-dump")]
        counts: [0; 2],
    };
    let mut vm_roots = 0usize;
    // Slab probes, occupied positions and empty visits all spend the same
    // old budget as edges. Count the difference across both walks.
    let offered = budget;
    if stop.scans_roots() || external.start < external.end {
        if stop.scans_roots() {
            roots.visit(&mut |run| {
                if cfg!(feature = "jit-dump") {
                    vm_roots = vm_roots.saturating_add(run.len());
                }
                // SAFETY: each run belongs to this stopped activation.
                unsafe { trace.roots(run.iter().copied()) }
            })?;
            // SAFETY: the heap owns both initialized banks throughout the stop.
            unsafe { trace.roots(h.scoped.iter().chain(&h.static_roots).copied())? };
        }
        // SAFETY: an occupied entry stays live until release drain.
        // Its target is reloaded from the current slab for each visit.
        budget = h
            .roots
            .scan(external, budget, |slot| unsafe { trace.root(slot) })?;
        #[cfg(feature = "gc-stats")]
        {
            trace.metrics.roots_end = Some(Instant::now());
        }
    }
    if matches!(trace.scope, Scope::Young | Scope::YoungDuringMark(_)) {
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        let start = Instant::now();
        for &parent in &h.dirty.parents {
            // SAFETY: old storage is pinned regardless of discovery.
            unsafe { trace.dirty(parent)? };
        }
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        {
            trace.metrics.detail.dirty_time = start.elapsed();
        }
    }
    // SAFETY: only the bounded old walk may leave pending work.
    // All owners remain pinned until this stop commits.
    let remaining = unsafe { trace.advance(budget)? };
    #[cfg(feature = "jit-dump")]
    jit_metrics::traced(trace.counts[0], trace.counts[1]);
    Ok((vm_roots, offered.map_or(0, |slots| slots - remaining)))
}

impl Trace<'_> {
    unsafe fn roots(&mut self, slots: impl Iterator<Item = GcSlot>) -> Result<(), GcError> {
        for slot in slots {
            // SAFETY: the caller supplied rooted slots of this heap.
            unsafe { self.root(slot)? };
        }
        Ok(())
    }

    #[inline]
    unsafe fn root(&mut self, slot: GcSlot) -> Result<(), GcError> {
        #[cfg(feature = "gc-stats")]
        {
            self.metrics.roots += 1;
        }
        if let Some(ptr) = slot.ptr() {
            // SAFETY: the caller supplied a rooted slot of this heap.
            unsafe { self.discover(ptr)? };
        }
        Ok(())
    }

    #[inline(always)]
    unsafe fn discover(&mut self, ptr: GcPtr) -> Result<(), GcError> {
        let scan_young = !matches!(self.scope, Scope::Old);
        let scan_old = !matches!(self.scope, Scope::Young);
        // SAFETY: inspect immutable leaves before age or page geometry.
        if unsafe { ptr.is_immortal() } {
            if scan_old {
                self.literals.mark(ptr);
            }
            return Ok(());
        }
        // A young edge seen by an old-only step will be read again from
        // the remembered destination or a fresh root at the next Minor.
        let old = unsafe { ptr.is_old() };
        let selected = if old { scan_old } else { scan_young };
        if !selected {
            return Ok(());
        }
        // SAFETY: all selected managed objects remain pinned until commit.
        if unsafe { ptr.mark(scan_old.then_some(&mut *self.callables)) } {
            // Only a first discovery with outgoing edges needs a queue.
            // A joint Minor leaves its old work for the next Major step.
            let queue = match &mut self.scope {
                Scope::YoungDuringMark(queue) if old => &mut **queue,
                _ => &mut self.work.gray,
            };
            #[cfg(test)]
            if mem::take(self.fail_growth) {
                return Err(GcError::AllocationFailure);
            }
            queue
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            queue.push(ptr);
            #[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
            {
                let detail = &mut self.metrics.detail;
                detail.gray = detail.gray.max(queue.len());
            }
        }
        Ok(())
    }

    unsafe fn advance(&mut self, budget: Option<usize>) -> Result<usize, GcError> {
        let mut remaining = budget.unwrap_or(usize::MAX);
        while remaining != 0 {
            let Some((ptr, start)) = self.work.pop() else {
                break;
            };
            #[cfg(feature = "jit-dump")]
            {
                self.counts[0] += usize::from(start == 0);
            }
            // SAFETY: no reclamation during a walk. Every borrow ends
            // before saving the next physical index in the owner.
            const CHUNK: usize = 1024;
            let before = remaining;
            let limit = remaining.min(CHUNK);
            let next = unsafe {
                ptr.visit_slice(start, limit, &mut |edges| {
                    if budget.is_some() {
                        remaining = remaining.saturating_sub(edges.len());
                    }
                    self.edges(ptr, edges)
                })?
            };
            if let Some(offset) = next {
                #[cfg(test)]
                if mem::take(self.fail_growth) {
                    return Err(GcError::AllocationFailure);
                }
                let tails = &mut self.work.tails;
                tails
                    .try_reserve(1)
                    .map_err(|_| GcError::AllocationFailure)?;
                tails.push((ptr, offset));
                #[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
                {
                    let detail = &mut self.metrics.detail;
                    detail.tails = detail.tails.max(tails.len());
                }
            }
            // A cleared Future or an empty Native callback still takes work.
            if budget.is_some() && remaining == before {
                remaining -= 1;
            }
        }
        Ok(remaining)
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

    unsafe fn dirty(&mut self, parent: GcPtr) -> Result<(), GcError> {
        // SAFETY: the queue pins a live old parent through this stop.
        let Some(cards) = (unsafe { parent.card_bytes() }) else {
            #[cfg(feature = "jit-dump")]
            {
                self.counts[0] += 1;
            }
            // All writes to a cardless owner are covered by this one record.
            return unsafe { parent.visit_edges(&mut |edges| self.edges(parent, edges)) };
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
