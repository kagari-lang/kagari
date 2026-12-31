//! Storage publication and reclamation. Weak owners have detached
//! before this module can return any slot to the allocator.

#[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;

#[cfg(not(test))]
use crate::heap::SPARE_LIMIT;
#[cfg(feature = "gc-stats")]
use crate::heap::metrics::Metrics;
use crate::heap::{GcError, GcHeap, page::PAGE_BYTES, roots::RootProvider, storage::GcPtr};
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;

use super::{Collection, Phase, STEP_OWNERS, Stop};

impl GcHeap {
    pub(super) fn commit_storage(&mut self, kind: Collection, stop: Stop) {
        let debt = self.live_bytes.saturating_sub(self.next_threshold);
        if matches!(stop, Stop::Finish) {
            // The closing Minor left only old allocations.
            self.classes.freeze();
            self.phase = if self.old_individual == 0 && !self.classes.has_unswept() {
                Phase::Idle
            } else {
                Phase::Sweep {
                    blocks: self.old_individual,
                }
            };
        } else {
            self.sweep_range(kind);
        }
        if kind == Collection::Full {
            self.dirty.full_required = false;
            self.major_retained = self.live_bytes;
            self.since_major = 0;
        }
        self.baseline = self.live_bytes;
        self.publish_threshold(debt, 0);
        self.trim_empty_log();
        #[cfg(feature = "jit-dump")]
        self.record_storage(true);
    }

    #[cfg(feature = "jit-dump")]
    pub(super) fn record_storage(&self, committed: bool) {
        jit_metrics::retained(
            committed,
            self.live_bytes,
            self.classes.attached_bytes() + self.block_bytes,
        );
    }

    fn trim_empty_log(&mut self) {
        // A burst can leave the buffer larger than the surviving graph.
        if self.dirty.parents.capacity() > self.live_bytes / size_of::<GcPtr>()
            && self.dirty.parents.is_empty()
        {
            self.dirty.parents = Vec::new();
        }
    }

    fn sweep_range(&mut self, kind: Collection) {
        let allocated = self.live_bytes - self.baseline;
        if kind == Collection::Minor {
            self.since_major = self.since_major.saturating_add(allocated);
        }
        self.roots.committed();
        let logged = self.dirty.consume(kind);
        let _cleared = if self.dirty.full_required {
            debug_assert!(kind == Collection::Full);
            self.classes.clear_surviving_cards()
        } else {
            logged
        };
        #[cfg(feature = "gc-stats")]
        {
            self.metrics.cleared = _cleared;
        }
        let marking = self.phase.marking();
        #[cfg(test)]
        let spare_limit = self.spare_limit;
        #[cfg(not(test))]
        let spare_limit = SPARE_LIMIT;
        let small = self
            .classes
            .sweep(kind, allocated.min(spare_limit), marking);
        self.live_bytes -= small;
        let first = self.first_block(kind);
        let reset_cards = self.dirty.full_required;
        let removed = self.individual.extract_if(first.., |block| {
            // SAFETY: this entry owns one initialized individual object.
            let Some(_cleared) =
                (unsafe { block.object_ptr().sweep_individual(reset_cards, marking) })
            else {
                return true;
            };
            #[cfg(feature = "gc-stats")]
            {
                self.metrics.cleared += _cleared;
            }
            false
        });
        for block in removed {
            self.live_bytes -= block.size();
            #[cfg(feature = "jit-dump")]
            {
                self.block_bytes -= block.size();
            }
        }
        self.old_individual = self.individual.len();
        if kind == Collection::Minor {
            self.observe_minor(allocated);
        }
    }

    pub(super) fn finish_quarantine(&mut self) {
        match self.phase {
            Phase::Mark(_) => self.abort(Collection::Full),
            Phase::Sweep { .. } => {
                self.reclaim(Stop::DrainSweep);
            }
            Phase::Idle => {}
        }
    }

    // SAFETY: the caller presents a rooted stop and no pending mutator.
    pub(super) unsafe fn sweep_stop(
        &mut self,
        _roots: &dyn RootProvider,
        stop: Stop,
    ) -> Result<usize, GcError> {
        self.check_quarantine()?;
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let start = Instant::now();
        #[cfg(feature = "gc-stats")]
        let before = self.live_bytes;
        #[cfg(feature = "gc-stats")]
        {
            self.metrics = Metrics::default();
        }
        self.classes.commit_allocations();
        #[cfg(any(test, feature = "gc-stress"))]
        let graph = unsafe { self.snapshot(_roots, Collection::Minor)? };
        let processed = self.reclaim(stop);
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = graph {
            // SAFETY: there was no intervening allocation or mutator access.
            unsafe { graph.check_sweep(self, stop) };
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::gc_stop(start, Some((start, start)), 0);
        #[cfg(feature = "gc-stats")]
        self.record_stop(stop, before, start, Some((start, start)));
        Ok(processed)
    }

    // All active words are committed. Sweeping consumes no roots and
    // cannot run a destructor, perform required growth or undo progress.
    fn reclaim(&mut self, stop: Stop) -> usize {
        let (budget, target) = match stop {
            Stop::DrainSweep => (usize::MAX, None),
            Stop::Sweep(owners) => (owners, None),
            Stop::RecoverSweep(request) => (usize::MAX, self.max_live_bytes.checked_sub(request)),
            _ => unreachable!(),
        };
        let mut bytes = 0;
        #[cfg(feature = "gc-stats")]
        let storage = self.individual.len() + self.classes.attached_bytes() / PAGE_BYTES;
        let before = self.live_bytes;
        let Phase::Sweep { blocks } = &mut self.phase else {
            unreachable!()
        };
        let initial = *blocks;
        for _ in 0..initial.min(budget) {
            *blocks -= 1;
            let index = *blocks;
            let ptr = self.individual[index].object_ptr();
            bytes += self.individual[index].size();
            // SAFETY: the unswept prefix is allocated, old and pinned.
            // Stores since freeze may have recorded this very owner.
            if unsafe { ptr.is_marked() } {
                unsafe { ptr.clear_individual_mark() };
            } else {
                self.old_individual -= 1;
                self.individual.swap(index, self.old_individual);
                let block = self.individual.swap_remove(self.old_individual);
                self.live_bytes -= block.size();
                #[cfg(feature = "jit-dump")]
                {
                    self.block_bytes -= block.size();
                }
                if target.is_some_and(|limit| self.live_bytes <= limit) {
                    break;
                }
            }
        }
        let count = initial - *blocks;
        let pages = if let Some(limit) = target {
            let mut pages = 0;
            while self.live_bytes > limit {
                // Even an empty page cannot refund more than PAGE_BYTES.
                // Batch only pages that must precede the first possible fit.
                let chunk = (self.live_bytes - limit)
                    .div_ceil(PAGE_BYTES)
                    .min(STEP_OWNERS);
                let (freed, examined) = self.classes.sweep_frozen(chunk);
                self.live_bytes -= freed;
                pages += examined;
                if examined < chunk {
                    break;
                }
            }
            pages
        } else {
            let (freed, pages) = self.classes.sweep_frozen(budget - count);
            self.live_bytes -= freed;
            pages
        };
        #[cfg(feature = "gc-stats")]
        {
            self.metrics.blocks = count;
            self.metrics.pages = pages;
            self.metrics.releases =
                storage - self.individual.len() - self.classes.attached_bytes() / PAGE_BYTES;
        }
        if *blocks == 0 && !self.classes.has_unswept() {
            self.phase = Phase::Idle;
            self.trim_empty_log();
        }
        let reclaimed = before - self.live_bytes;
        self.baseline -= reclaimed;
        self.major_retained -= reclaimed;
        self.publish_threshold(before.saturating_sub(self.next_threshold), 0);
        #[cfg(feature = "jit-dump")]
        self.record_storage(false);
        bytes.saturating_add(pages.saturating_mul(PAGE_BYTES))
    }
}
