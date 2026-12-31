//! Post-store recording for both young tracing and incremental remark.
//! No operation here may poll, invoke script code or request store replay.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use crate::task::discard_panic;
use kagari_exec::heap::{BARRIER, LARGE, REMEMBERED};
#[cfg(test)]
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{GcHeap, collection::Collection, storage::GcPtr};

#[derive(Default)]
pub(super) struct Remembered {
    pub(super) parents: Vec<GcPtr>,
    pub(super) full_required: bool,
    #[cfg(test)]
    fail_growth: bool,
    #[cfg(test)]
    panic_before_commit: bool,
}

impl Remembered {
    /// # Safety
    /// The parent is a live, exclusively owned object. A supplied range
    /// covers committed writes in its physical reference array tail.
    #[inline]
    pub(super) unsafe fn store(&mut self, parent: GcPtr, range: Option<(usize, usize)>) {
        // SAFETY: the store just completed and no transfer intervened.
        let flags = unsafe { parent.flags() };
        if flags & BARRIER == 0 {
            return;
        }
        if let Some((start, count)) = range {
            if count == 0 {
                return;
            }
            // SAFETY: this range belongs to a physical reference tail.
            unsafe { parent.dirty_cards(start, count) };
        }
        if flags & REMEMBERED == 0 {
            // SAFETY: this old parent is absent from the current log.
            unsafe { self.append(parent) };
        }
    }

    /// # Safety
    /// The caller established OLD without REMEMBERED on a live managed
    /// parent and already dirtied any destination cards.
    unsafe fn append(&mut self, parent: GcPtr) {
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
        // SAFETY: resolve the layout while failure can still leave both
        // the log and header unchanged. No callback during publication.
        let carded = unsafe { parent.card_tail().is_some() };
        #[cfg(test)]
        assert!(!mem::take(&mut self.panic_before_commit), "recorder unwind");
        self.parents.push(parent);
        unsafe { parent.remember(carded) };
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.remembered = c.remembered.saturating_add(1));
    }

    /// Full sweep rewrites individual survivors' flags and cards in place.
    /// Page sweep only touches promoted headers, so reset queued page slots here.
    pub(super) fn consume(&mut self, collection: Collection) -> usize {
        let mut cleared = 0;
        for parent in self.parents.drain(..) {
            // SAFETY: until consumption, all logged parents remain allocated.
            unsafe {
                if collection == Collection::Full && parent.flags() & LARGE != 0 {
                    continue;
                }
                // A missing record requires resetting all surviving
                // page arrays at sweep, including the logged subset.
                if !self.full_required {
                    cleared += parent.clear_cards();
                }
                parent.forget();
            }
        }
        cleared
    }
}

impl GcHeap {
    #[cfg(test)]
    pub(crate) fn fail_next_dirty_append(&mut self) {
        self.dirty.fail_growth = true;
    }

    #[cfg(test)]
    pub(crate) fn panic_on_next_dirty_append(&mut self) {
        self.dirty.panic_before_commit = true;
    }

    /// # Safety
    /// Generated code has committed a reference store to this old,
    /// unremembered managed parent. The actor cannot collect or reenter.
    pub(crate) unsafe fn remember_generated(&mut self, parent: *mut u8) {
        // Generated code cannot replay a committed store. Contain even
        // unexpected metadata failures as a lost record, then let the
        // caller revoke machine credit before the next instruction.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: generated code checked both header bits before entry.
            let ptr = unsafe { GcPtr::from_parent(parent) };
            debug_assert_eq!(unsafe { ptr.flags() } & (BARRIER | REMEMBERED), BARRIER);
            unsafe { self.dirty.append(ptr) };
        })) {
            self.dirty.full_required = true;
            discard_panic(payload);
        }
    }
}
