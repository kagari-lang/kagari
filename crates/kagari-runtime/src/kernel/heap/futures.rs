use std::{collections::HashMap, sync::Arc};

use crate::kernel::{
    code::{BodyIndex, CodeLease},
    task::PendingFuture,
};

use super::{GcError, GcHeap, GcSlot, ObjectLayout};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptAdmission {
    Unqueued,
    Queued,
}

enum ColdFuture {
    Script {
        lease: Arc<CodeLease>,
        body: BodyIndex,
        admission: ScriptAdmission,
    },
    Pending(PendingFuture),
}

/// Weak keys own cold Future metadata, never GC edges. The managed Future
/// itself traces any inline captures.
#[derive(Default)]
pub(super) struct FutureTable(HashMap<GcSlot, ColdFuture>);

impl FutureTable {
    fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    fn insert_new(&mut self, slot: GcSlot, future: ColdFuture) {
        let previous = self.0.insert(slot, future);
        debug_assert!(previous.is_none(), "sweep must prune a prior Future key");
    }

    fn script(
        &self,
        slot: GcSlot,
        expected: ScriptAdmission,
    ) -> Option<(Arc<CodeLease>, BodyIndex)> {
        match self.0.get(&slot)? {
            ColdFuture::Script {
                lease,
                body,
                admission,
            } if *admission == expected => Some((lease.clone(), *body)),
            _ => None,
        }
    }

    /// Process only after complete marking and before reclaiming allocations.
    pub(super) unsafe fn prune_marked(&mut self) {
        // SAFETY: these keys were registered live in this heap and are pruned
        // before any sweep allows their addresses to be reused.
        self.0
            .retain(|&slot, _| unsafe { slot.0.expect("Future allocation").is_marked() });
    }
}

impl GcHeap {
    /// Allocate a cold script Future with inline reference and scalar captures.
    /// This does not collect. Root the returned Future before the next safepoint.
    /// The VM owns matching the two banks to the selected body before execution.
    ///
    /// # Safety
    /// Reference captures must satisfy `alloc`'s edge contract, including
    /// literal leases.
    pub(in crate::kernel) unsafe fn alloc_script_future(
        &mut self,
        lease: Arc<CodeLease>,
        body: BodyIndex,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::future(refs.len(), scalars.len())?;
        self.futures.reserve()?;
        // SAFETY: the layout matches the inline banks and the caller validates
        // every traced edge. The weak table is reserved before publishing.
        let slot = unsafe { self.allocate_tails(layout, 0, refs, scalars) }?;
        self.futures.insert_new(
            slot,
            ColdFuture::Script {
                lease,
                body,
                admission: ScriptAdmission::Unqueued,
            },
        );
        Ok(slot)
    }

    /// Allocate a pending Future leaf, retaining its exact completion state
    /// only until claimed or swept. Allocation does not run GC; root the
    /// returned Future before the next safepoint.
    pub(in crate::kernel) fn alloc_pending_future(
        &mut self,
        pending: PendingFuture,
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::future(0, 0)?;
        self.futures.reserve()?;
        // SAFETY: the fresh pending Future has no traced edges or scalar data.
        let slot = unsafe { self.allocate_tails(layout, 0, &[], &[]) }?;
        self.futures.insert_new(slot, ColdFuture::Pending(pending));
        Ok(slot)
    }

    /// Transfer the pending state to the scheduler once, without allocating.
    /// Other object kinds (including cold script Futures) are unchanged.
    ///
    /// # Safety
    /// `slot` must be null or designate its original live object. Foreign
    /// objects have no entry in this heap's table.
    pub(in crate::kernel) unsafe fn claim_pending_future(
        &mut self,
        slot: GcSlot,
    ) -> Option<PendingFuture> {
        if !matches!(self.futures.0.get(&slot), Some(ColdFuture::Pending(_))) {
            return None;
        }
        let Some(ColdFuture::Pending(pending)) = self.futures.0.remove(&slot) else {
            unreachable!("pending Future checked before removal");
        };
        Some(pending)
    }

    /// Test the physical object kind, independently of layout/variant tags and
    /// of cold, claimed, or pending state. Null is not a Future.
    ///
    /// # Safety
    /// A non-null slot must refer to its original live, readable object for this
    /// call. It need not belong to this heap; this does not prove heap ownership.
    pub(in crate::kernel) unsafe fn is_future(&self, slot: GcSlot) -> bool {
        // SAFETY: the caller keeps any non-null object readable.
        slot.0.is_some_and(|ptr| unsafe { ptr.is_future() })
    }

    /// Look up an unqueued, unclaimed script Future and clone its exact code
    /// lease. Use `refs` and `scalars` to borrow the inline captures.
    ///
    /// # Safety
    /// A non-null slot must refer to its original live object. A live object of
    /// another heap has no entry in this heap's table.
    pub(in crate::kernel) unsafe fn script_future(
        &self,
        slot: GcSlot,
    ) -> Option<(Arc<CodeLease>, BodyIndex)> {
        self.futures.script(slot, ScriptAdmission::Unqueued)
    }

    /// Reserve an unqueued script Future for an accepted queue entry. This
    /// neither allocates nor changes the inline captures. Returns false if no
    /// unqueued script entry exists; in that case nothing changes.
    ///
    /// # Safety
    /// A non-null slot must refer to its original live object. The queue must
    /// keep a successfully reserved Future reachable until entry or discard.
    pub(in crate::kernel) unsafe fn reserve_script_future(&mut self, slot: GcSlot) -> bool {
        let Some(ColdFuture::Script { admission, .. }) = self.futures.0.get_mut(&slot) else {
            return false;
        };
        if *admission != ScriptAdmission::Unqueued {
            return false;
        }
        *admission = ScriptAdmission::Queued;
        true
    }

    /// Look up a script Future reserved for queued entry and clone its exact
    /// code lease. Its inline captures remain available through `refs` and
    /// `scalars` until claim.
    ///
    /// # Safety
    /// A non-null slot must refer to its original live object. A live object of
    /// another heap has no entry in this heap's table.
    pub(in crate::kernel) unsafe fn queued_script_future(
        &self,
        slot: GcSlot,
    ) -> Option<(Arc<CodeLease>, BodyIndex)> {
        self.futures.script(slot, ScriptAdmission::Queued)
    }

    /// Remove a queued or unqueued script entry without allocating. Once
    /// claimed, no alias can look it up and both capture slices are empty.
    /// A slot with no script entry is unchanged.
    ///
    /// # Safety
    /// A non-null slot must refer to its original live object. When starting
    /// execution, retain the selected lease and copy captures into their new
    /// owner with references already rooted there before claiming. No competing
    /// reservation or claim may run between lookup and this commit. A canceled
    /// queue entry may instead discard the captures without transferring them.
    pub(in crate::kernel) unsafe fn claim_script_future(&mut self, slot: GcSlot) {
        if !matches!(self.futures.0.get(&slot), Some(ColdFuture::Script { .. })) {
            return;
        }
        let (key, _) = self
            .futures
            .0
            .remove_entry(&slot)
            .expect("cold script Future");
        // SAFETY: a cold-table key is a live Future owned by this heap.
        // The exclusive heap borrow rules out live tail slice borrows.
        unsafe { key.0.expect("Future allocation").clear_future_captures() };
    }
}
