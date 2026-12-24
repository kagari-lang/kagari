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
    storage::{GcPtr, arrays::CARD_SLOTS},
    strings::LoadedLiterals,
};
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;

use super::{Collection, Phase, Stop};

enum Scope<'a> {
    Full,
    Young { old: Option<&'a mut Vec<GcPtr>> },
    Old,
}

struct Trace<'a> {
    scope: Scope<'a>,
    gray: &'a mut Vec<GcPtr>,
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
pub(super) unsafe fn mark(h: &mut GcHeap, vm: &[GcSlot], stop: Stop) -> Result<(), GcError> {
    let mut local = Vec::new();
    let (scope, gray, slice) = match stop {
        Stop::Trace(Collection::Full) => (Scope::Full, &mut local, None),
        Stop::Trace(Collection::Minor) | Stop::Remark => {
            let old = match &mut h.phase {
                Phase::Mark(mark) => Some(&mut mark.gray),
                Phase::Idle | Phase::Sweep { .. } => None,
            };
            (Scope::Young { old }, &mut local, None)
        }
        Stop::Start(slots) | Stop::Mark(slots) => {
            let Phase::Mark(mark) = &mut h.phase else {
                unreachable!()
            };
            (Scope::Old, &mut mark.gray, Some((&mut mark.cursor, slots)))
        }
        Stop::Drain => {
            let Phase::Mark(mark) = &mut h.phase else {
                unreachable!()
            };
            // A closing check follows an empty worklist. It can only
            // have added previously undiscovered objects.
            debug_assert!(mark.cursor.is_none());
            (Scope::Old, &mut mark.gray, None)
        }
        Stop::Finish | Stop::Sweep(_) | Stop::DrainSweep => unreachable!(),
    };
    let mut trace = Trace {
        scope,
        gray,
        callables: &mut h.callables,
        literals: &mut h.literals,
        #[cfg(test)]
        fail_growth: &mut h.fail_mark_growth,
        #[cfg(feature = "gc-stats")]
        metrics: &mut h.metrics,
        #[cfg(feature = "jit-dump")]
        counts: [0; 2],
    };
    if stop.scans_roots() {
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
                // SAFETY: every registered root belongs to the stopped heap.
                unsafe { trace.discover(ptr)? };
            }
        }
        #[cfg(feature = "gc-stats")]
        {
            trace.metrics.roots_end = Some(Instant::now());
        }
    }
    if matches!(trace.scope, Scope::Young { .. }) {
        for &parent in &h.dirty.parents {
            // SAFETY: old storage is pinned regardless of discovery.
            unsafe { trace.dirty(parent)? };
        }
    }
    if let Some((cursor, slots)) = slice {
        // SAFETY: old owners have not moved or been reclaimed.
        unsafe { trace.advance(cursor, slots)? };
    } else {
        while let Some(ptr) = trace.gray.pop() {
            // SAFETY: every queued allocation remains readable until commit.
            unsafe { trace.scan(ptr)? };
        }
    }
    #[cfg(feature = "jit-dump")]
    jit_metrics::traced(trace.counts[0], trace.counts[1]);
    Ok(())
}

impl Trace<'_> {
    #[inline(always)]
    unsafe fn discover(&mut self, ptr: GcPtr) -> Result<(), GcError> {
        let leases = !matches!(self.scope, Scope::Young { old: None });
        // SAFETY: inspect immutable leaves before age or page geometry.
        if unsafe { ptr.is_immortal() } {
            if leases {
                self.literals.mark(ptr);
            }
            return Ok(());
        }
        // A young edge seen by an old-only step will be read again from
        // the remembered destination or a fresh root at the next Minor.
        let queue = match &mut self.scope {
            Scope::Old if !unsafe { ptr.is_old() } => return Ok(()),
            Scope::Young { old } if unsafe { ptr.is_old() } => {
                let Some(queue) = old else { return Ok(()) };
                &mut **queue
            }
            _ => &mut *self.gray,
        };
        // SAFETY: all selected managed objects remain pinned until commit.
        if unsafe { ptr.mark(leases.then_some(&mut *self.callables)) } {
            #[cfg(test)]
            if mem::take(self.fail_growth) {
                return Err(GcError::AllocationFailure);
            }
            queue
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            queue.push(ptr);
        }
        Ok(())
    }

    unsafe fn advance(
        &mut self,
        cursor: &mut Option<(GcPtr, usize)>,
        mut remaining: usize,
    ) -> Result<(), GcError> {
        while remaining != 0 {
            let Some((ptr, start)) = cursor.take().or_else(|| self.gray.pop().map(|p| (p, 0)))
            else {
                break;
            };
            #[cfg(feature = "jit-dump")]
            {
                self.counts[0] += usize::from(start == 0);
            }
            // SAFETY: only old objects reach this worklist. Every borrow
            // ends before saving the next physical index in the owner.
            let limit = remaining;
            let next = unsafe {
                ptr.visit_slice(start, limit, &mut |edges| {
                    remaining = remaining.saturating_sub(edges.len());
                    self.edges(ptr, edges)
                })?
            };
            if let Some(offset) = next {
                *cursor = Some((ptr, offset));
                break;
            }
            // A cleared Future or an empty Native callback still takes work.
            if remaining == limit {
                remaining -= 1;
            }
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
