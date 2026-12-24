#[cfg(any(test, feature = "gc-stress"))]
use std::ptr;
use std::{collections::HashMap, sync::Arc};

use kagari_exec::abi::representation::SlotBank;

use crate::{
    code::{BodyIndex, CodeLease},
    task::{PendingFuture, pair::PairPlan, scope::ScopeCapability, script::ScriptTask},
    vm::driver::TaskOrigin,
};

#[cfg(any(test, feature = "gc-stress"))]
use super::verify::{Owner, Owners};
use super::{GcError, GcHeap, GcSlot, ObjectLayout};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptAdmission {
    Unqueued,
    Queued,
}

enum Awaitable {
    Script {
        lease: Arc<CodeLease>,
        body: BodyIndex,
        admission: ScriptAdmission,
    },
    Pending(PendingFuture),
    Pair {
        plan: Arc<PairPlan>,
        origin: TaskOrigin,
    },
    Task(Arc<ScriptTask>),
    Scope(ScopeCapability),
}

/// Weak keys own awaitable metadata, never GC edges. Managed tails trace
/// cold Future captures and cached Task reference results.
#[derive(Default)]
pub(super) struct FutureTable(HashMap<GcSlot, Awaitable>);

#[cfg(any(test, feature = "gc-stress"))]
impl FutureTable {
    pub(super) fn check_owners(&self, owners: &mut Owners) {
        for (&slot, entry) in &self.0 {
            let id = match entry {
                Awaitable::Script {
                    lease,
                    body,
                    admission,
                } => Owner::Script {
                    lease: Arc::as_ptr(lease).addr(),
                    body: body.index(),
                    queued: *admission == ScriptAdmission::Queued,
                },
                // The result descriptor lives inside the shared pending state.
                Awaitable::Pending(pending) => {
                    Owner::Pending(ptr::from_ref(pending.result()).addr())
                }
                Awaitable::Pair { plan, .. } => Owner::Pair(Arc::as_ptr(plan).addr()),
                Awaitable::Task(task) => Owner::Task(Arc::as_ptr(task).addr()),
                Awaitable::Scope(scope) => Owner::Scope(scope.actor.as_ptr().addr(), scope.id),
            };
            assert!(owners.insert(slot, id).is_none());
        }
    }
}

impl FutureTable {
    fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    fn insert_new(&mut self, slot: GcSlot, awaitable: Awaitable) {
        let previous = self.0.insert(slot, awaitable);
        debug_assert!(previous.is_none(), "sweep must prune a prior awaitable key");
    }

    fn script(
        &self,
        slot: GcSlot,
        expected: ScriptAdmission,
    ) -> Option<(Arc<CodeLease>, BodyIndex)> {
        match self.0.get(&slot)? {
            Awaitable::Script {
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
            .retain(|&slot, _| unsafe { slot.ptr().expect("awaitable allocation").is_marked() });
    }
}

impl GcHeap {
    pub(crate) fn alloc_task_scope(&mut self, scope: ScopeCapability) -> Result<GcSlot, GcError> {
        self.futures.reserve()?;
        let slot = self.alloc_leaf(0, &[])?;
        self.futures.insert_new(slot, Awaitable::Scope(scope));
        Ok(slot)
    }

    pub(crate) fn task_scope_capability(&self, slot: GcSlot) -> Option<&ScopeCapability> {
        match self.futures.0.get(&slot)? {
            Awaitable::Scope(scope) => Some(scope),
            _ => None,
        }
    }

    /// Mint a Task with a traced slot reserved only for a reference output.
    /// Allocation does not collect. The caller must root the new handle.
    pub(crate) fn alloc_script_task(&mut self, task: Arc<ScriptTask>) -> Result<GcSlot, GcError> {
        let refs = if SlotBank::for_value(&task.output) == SlotBank::Ref {
            &[GcSlot::NULL][..]
        } else {
            &[][..]
        };
        let layout = ObjectLayout::new(refs.len(), 0)?;
        self.futures.reserve()?;
        // SAFETY: the only potential edge is initially null.
        let slot = unsafe { self.allocate_tails(layout, 0, refs, &[]) }?;
        self.futures.insert_new(slot, Awaitable::Task(task));
        Ok(slot)
    }

    /// Look up a live Task without claiming it. Only this heap can mint its key.
    pub(crate) fn script_task(&self, slot: GcSlot) -> Option<&Arc<ScriptTask>> {
        match self.futures.0.get(&slot)? {
            Awaitable::Task(task) => Some(task),
            _ => None,
        }
    }

    /// Allocate a cold pair Future. The caller retains the verified operands
    /// through allocation and roots the new object before collecting.
    ///
    /// # Safety
    /// Both inputs are live edges in this heap with the plan's exact types.
    pub(crate) unsafe fn alloc_pair_future(
        &mut self,
        plan: Arc<PairPlan>,
        origin: TaskOrigin,
        refs: [GcSlot; 2],
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::future(2, 0)?;
        self.futures.reserve()?;
        // SAFETY: the caller owns both live inputs and this does not collect.
        let slot = unsafe { self.allocate_tails(layout, 0, &refs, &[]) }?;
        self.futures
            .insert_new(slot, Awaitable::Pair { plan, origin });
        Ok(slot)
    }

    pub(crate) fn pair_future(&self, slot: GcSlot) -> Option<(&Arc<PairPlan>, &TaskOrigin)> {
        match self.futures.0.get(&slot)? {
            Awaitable::Pair { plan, origin } => Some((plan, origin)),
            _ => None,
        }
    }

    /// Consume the outer Future without touching either operand's admission.
    /// Its new owner must clear the capture tail after transfer or discard.
    ///
    /// # Safety
    /// `slot` is a live, rooted pair in this heap.
    pub(crate) unsafe fn reserve_pair_future(&mut self, slot: GcSlot) {
        assert!(matches!(
            self.futures.0.remove(&slot),
            Some(Awaitable::Pair { .. })
        ));
    }

    /// # Safety
    /// The caller owns a reserved, rooted pair; its captures must already have
    /// another owner if still needed. No tail loans may survive the call.
    pub(crate) unsafe fn clear_pair_captures(&mut self, slot: GcSlot) {
        // SAFETY: the reserved pair has a physical Future header and inline tail.
        unsafe { slot.ptr().expect("pair allocation").clear_future_captures() };
    }

    /// Allocate a cold script Future with inline reference and scalar captures.
    /// This does not collect. Root the returned Future before the next safepoint.
    /// The VM owns matching the two banks to the selected body before execution.
    ///
    /// # Safety
    /// Reference captures must satisfy `alloc`'s edge contract, including
    /// literal leases.
    pub(crate) unsafe fn alloc_script_future(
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
            Awaitable::Script {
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
    pub(crate) fn alloc_pending_future(
        &mut self,
        pending: PendingFuture,
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::future(0, 0)?;
        self.futures.reserve()?;
        // SAFETY: the fresh pending Future has no traced edges or scalar data.
        let slot = unsafe { self.allocate_tails(layout, 0, &[], &[]) }?;
        self.futures.insert_new(slot, Awaitable::Pending(pending));
        Ok(slot)
    }

    pub(crate) fn pending_future(&self, slot: GcSlot) -> Option<&PendingFuture> {
        match self.futures.0.get(&slot)? {
            Awaitable::Pending(pending) => Some(pending),
            _ => None,
        }
    }

    /// Transfer the pending state to the scheduler once, without allocating.
    /// Other object kinds (including cold script Futures) are unchanged.
    ///
    /// # Safety
    /// An object slot must designate its original live object. Foreign
    /// objects have no entry in this heap's table.
    pub(crate) unsafe fn claim_pending_future(&mut self, slot: GcSlot) -> Option<PendingFuture> {
        if !matches!(self.futures.0.get(&slot), Some(Awaitable::Pending(_))) {
            return None;
        }
        let Some(Awaitable::Pending(pending)) = self.futures.0.remove(&slot) else {
            unreachable!("pending Future checked before removal");
        };
        Some(pending)
    }

    /// Test the physical object kind, independently of layout/variant tags and
    /// of cold, claimed, or pending state. Null is not a Future.
    ///
    /// # Safety
    /// An object slot must refer to its original live, readable object for this
    /// call. It need not belong to this heap; this does not prove heap ownership.
    #[cfg(test)]
    pub(crate) unsafe fn is_future(&self, slot: GcSlot) -> bool {
        // SAFETY: the caller keeps any non-null object readable.
        slot.ptr().is_some_and(|ptr| unsafe { ptr.is_future() })
    }

    /// Look up an unqueued, unclaimed script Future and clone its exact code
    /// lease. Use `refs` and `scalars` to borrow the inline captures.
    ///
    /// # Safety
    /// An object slot must refer to its original live object. A live object of
    /// another heap has no entry in this heap's table.
    pub(crate) unsafe fn script_future(&self, slot: GcSlot) -> Option<(Arc<CodeLease>, BodyIndex)> {
        self.futures.script(slot, ScriptAdmission::Unqueued)
    }

    /// Reserve an unqueued script Future for an accepted queue entry. This
    /// neither allocates nor changes the inline captures. Returns false if no
    /// unqueued script entry exists; in that case nothing changes.
    ///
    /// # Safety
    /// An object slot must refer to its original live object. The queue must
    /// keep a successfully reserved Future reachable until entry or discard.
    pub(crate) unsafe fn reserve_script_future(&mut self, slot: GcSlot) -> bool {
        let Some(Awaitable::Script { admission, .. }) = self.futures.0.get_mut(&slot) else {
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
    /// An object slot must refer to its original live object. A live object of
    /// another heap has no entry in this heap's table.
    pub(crate) unsafe fn queued_script_future(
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
    /// An object slot must refer to its original live object. When starting
    /// execution, retain the selected lease and copy captures into their new
    /// owner with references already rooted there before claiming. No competing
    /// reservation or claim may run between lookup and this commit. A canceled
    /// queue entry may instead discard the captures without transferring them.
    pub(crate) unsafe fn claim_script_future(&mut self, slot: GcSlot) {
        if !matches!(self.futures.0.get(&slot), Some(Awaitable::Script { .. })) {
            return;
        }
        let (key, _) = self
            .futures
            .0
            .remove_entry(&slot)
            .expect("cold script Future");
        // SAFETY: a cold-table key is a live Future owned by this heap.
        // The exclusive heap borrow rules out live tail slice borrows.
        unsafe {
            key.ptr()
                .expect("Future allocation")
                .clear_future_captures()
        };
    }
}
