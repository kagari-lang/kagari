//! Post-store recording for both young tracing and incremental remark.
//! No operation here may poll, invoke script code or request store replay.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use kagari_exec::heap::{CLEAN_OLD, LARGE, OLD};
#[cfg(test)]
use std::mem;

use super::{GcHeap, collection::Collection, storage::GcPtr};

#[derive(Default)]
pub(super) struct Remembered {
    pub(super) parents: Vec<GcPtr>,
    pub(super) full_required: bool,
    #[cfg(test)]
    fail_growth: bool,
}

impl Remembered {
    /// # Safety
    /// The parent is a live, exclusively owned object. A supplied range
    /// covers committed writes in its physical reference array tail.
    #[inline]
    pub(super) unsafe fn store(&mut self, parent: GcPtr, range: Option<(usize, usize)>) {
        // SAFETY: the store just completed and no transfer intervened.
        let flags = unsafe { parent.flags() };
        if flags & OLD == 0 {
            return;
        }
        if let Some((start, count)) = range {
            if count == 0 {
                return;
            }
            if flags & LARGE != 0 {
                // SAFETY: only large reference arrays own cards.
                unsafe { parent.dirty_cards(start, count) };
            }
        }
        if flags & CLEAN_OLD != 0 {
            // SAFETY: this old parent is absent from the current log.
            unsafe { self.append(parent) };
        }
    }

    /// # Safety
    /// The caller established OLD without REMEMBERED on a live managed
    /// parent and already dirtied any destination cards.
    pub(super) unsafe fn append(&mut self, parent: GcPtr) {
        if self.full_required {
            return;
        }
        #[cfg(test)]
        if mem::take(&mut self.fail_growth) {
            self.full_required = true;
            return;
        }
        if self.parents.try_reserve(1).is_err() {
            // The write is observable. Only a fresh full trace may commit.
            self.full_required = true;
            return;
        }
        self.parents.push(parent);
        // SAFETY: the log owns this entry until a successful consuming stop.
        unsafe { parent.toggle_remembered() };
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.remembered = c.remembered.saturating_add(1));
    }

    /// Full sweep rewrites individual survivors' flags and cards in place.
    /// Page sweep only touches promoted headers, so reset queued page slots here.
    pub(super) fn consume(&mut self, collection: Collection) {
        for parent in self.parents.drain(..) {
            // SAFETY: until consumption, all logged parents remain allocated.
            unsafe {
                if collection == Collection::Minor {
                    parent.clear_cards();
                } else if parent.flags() & LARGE != 0 {
                    continue;
                }
                parent.toggle_remembered();
            }
        }
    }
}

impl GcHeap {
    #[cfg(test)]
    pub(crate) fn fail_next_dirty_append(&mut self) {
        self.dirty.fail_growth = true;
    }

    /// # Safety
    /// Generated code has committed a reference store to this old,
    /// unremembered managed parent. The actor cannot collect or reenter.
    pub(crate) unsafe fn remember_generated(&mut self, parent: *mut u8) {
        // SAFETY: generated code checked both header bits before entry.
        unsafe { self.dirty.append(GcPtr::from_parent(parent)) };
    }
}
