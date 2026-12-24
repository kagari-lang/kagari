//! Storage publication and reclamation. Weak owners have detached
//! before this module can return any slot to the allocator.

#[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;

#[cfg(feature = "gc-stats")]
use crate::heap::metrics::Metrics;
use crate::heap::{GcError, GcHeap, GcSlot, storage::GcPtr};
#[cfg(feature = "jit-dump")]
use crate::{heap::page::SLOT_SIZES, jit_metrics};

use super::{Collection, Phase, Stop};

pub(in crate::heap) struct SweepBudget {
    owners: usize,
    pub(in crate::heap) releases: usize,
}

impl SweepBudget {
    const ALL: Self = Self {
        owners: usize::MAX,
        releases: usize::MAX,
    };

    pub(in crate::heap) fn visit(&mut self) -> bool {
        if self.owners == 0 || self.releases == 0 {
            return false;
        }
        self.owners -= 1;
        true
    }
}

impl GcHeap {
    pub(super) fn commit_storage(&mut self, kind: Collection, stop: Stop) {
        if matches!(stop, Stop::Finish) {
            // Closing already promoted the entire young interval and
            // consumed the log. Only a private writer needs an available page.
            self.live_bytes -= self.classes.freeze(self.reserved_string);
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
        self.update_threshold();
        self.trim_empty_log();
        #[cfg(feature = "jit-dump")]
        self.record_storage(true);
    }

    #[cfg(feature = "jit-dump")]
    fn record_storage(&self, committed: bool) {
        jit_metrics::retained(
            committed,
            self.live_bytes,
            self.reserved_string
                .map_or(0, |(_, class)| SLOT_SIZES[class]),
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
    }

    pub(super) fn finish_quarantine(&mut self) {
        match self.phase {
            Phase::Mark(_) => self.abort(Collection::Full),
            Phase::Sweep { .. } => self.reclaim(SweepBudget::ALL),
            Phase::Idle => {}
        }
    }

    // SAFETY: the caller presents a rooted stop and no pending mutator.
    pub(super) unsafe fn sweep_stop(&mut self, _vm: &[GcSlot], stop: Stop) -> Result<(), GcError> {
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
        let graph = unsafe { self.snapshot(_vm, Collection::Minor)? };
        let budget = match stop {
            Stop::DrainSweep => SweepBudget::ALL,
            Stop::Sweep(owners) => SweepBudget {
                owners,
                releases: 512,
            },
            _ => unreachable!(),
        };
        self.reclaim(budget);
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = graph {
            // SAFETY: there was no intervening allocation or mutator access.
            unsafe { graph.check_sweep(self) };
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::gc_stop(start, Some((start, start)), 0);
        #[cfg(feature = "gc-stats")]
        self.record_stop(stop, before, start, Some((start, start)));
        Ok(())
    }

    // All active words are committed. Sweeping consumes no roots and
    // cannot run a destructor, perform required growth or undo progress.
    fn reclaim(&mut self, mut budget: SweepBudget) {
        let before = self.live_bytes;
        let Phase::Sweep { blocks } = &mut self.phase else {
            unreachable!()
        };
        while *blocks != 0 && budget.visit() {
            *blocks -= 1;
            let index = *blocks;
            let ptr = self.individual[index].object_ptr();
            #[cfg(feature = "gc-stats")]
            {
                self.metrics.blocks += 1;
            }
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
                budget.releases -= 1;
            }
        }
        #[cfg(feature = "gc-stats")]
        let pages = budget.owners;
        self.live_bytes -= self.classes.sweep_frozen(self.pool.as_ref(), &mut budget);
        #[cfg(feature = "gc-stats")]
        {
            self.metrics.pages += pages - budget.owners;
        }
        if *blocks == 0 && !self.classes.has_unswept() {
            self.phase = Phase::Idle;
            self.trim_empty_log();
        }
        let reclaimed = before - self.live_bytes;
        self.baseline -= reclaimed;
        self.major_retained -= reclaimed;
        self.update_threshold();
        #[cfg(feature = "jit-dump")]
        self.record_storage(false);
    }
}
