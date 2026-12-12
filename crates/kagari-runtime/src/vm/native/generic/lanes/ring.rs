//! Provider access to logical ring lanes without exposing physical positions.

use crate::{
    heap::storage::native::lanes::{
        LaneError,
        ring::{RingEdit, RingLane},
    },
    native::payload::NativeData,
    vm::check_execution_cancel,
};

use super::{
    BoundStorage, GenericCtx, GenericValue, LaneRead, NativeFault, Owner, poll_allocation,
};

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Number of live elements in the ring.
    pub fn ring_len<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
    ) -> Result<usize, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.lane_kind(owner, lane, true)?;
        self.read_lanes::<T, _>(owner, |_, views| Ok(views.ring_len(lane)?))
    }

    /// Current logical revision. Capacity changes do not advance it.
    pub fn ring_revision<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
    ) -> Result<u64, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.lane_kind(owner, lane, true)?;
        self.read_lanes::<T, _>(owner, |_, views| {
            views.ring_kind(lane)?;
            Ok(views.revision())
        })
    }

    /// Copy a live element at a zero-based offset from the front into this scope.
    pub fn ring_lookup<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        element: usize,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        self.lookup_element(owner, lane, element, true)
    }

    /// Keep at least `capacity` slots. Any growth linearizes the live elements
    /// in a staged block; on failure the original ring is unchanged.
    pub fn ring_reserve<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        capacity: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.run_ring_edit::<T>(owner, lane, RingEdit::Reserve(capacity))
    }

    /// Push at the front if `front`, otherwise at the back. Any required growth
    /// commits together with the insertion and a single revision advance.
    pub fn ring_push<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        value: &GenericValue<'_>,
        front: bool,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.lane_kind(owner, lane, true)?;
        let value = self.check_lane_input(owner, lane, value)?;
        self.run_ring_edit::<T>(owner, lane, RingEdit::Push { front, value })
    }

    /// Remove from the requested end, first rooting any reference result in
    /// this scope. An empty ring returns `None` without advancing revision.
    pub fn ring_pop<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        front: bool,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.lane_kind(owner, lane, true)?;
        if self.edit_lanes::<T, _>(owner, |_, views| views.ring_len(lane))? == 0 {
            return Ok(None);
        }
        Ok(self
            .take_lane_value::<T>(owner, lane, LaneRead::RingPop(front))?
            .map(|data| self.mint(data)))
    }

    /// Drop all live elements, advancing revision and keeping capacity.
    pub fn ring_clear<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.lane_kind(owner, lane, true)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.ring_clear(lane))
    }

    fn run_ring_edit<T: NativeData>(
        &mut self,
        owner: Owner<'_>,
        lane: usize,
        edit: RingEdit,
    ) -> Result<(), NativeFault> {
        let at = RingLane {
            owner: owner.slot,
            tag: owner.storage.tag,
            guard: self.scope.guard(owner.slot),
            index: lane,
            kind: self.lane_kind(owner, lane, true)?,
        };
        // SAFETY: the checked owner, guard and any input stay live across GC.
        let upcoming = unsafe { self.execution.heap.ring_edit_bytes::<T>(&at, edit) }?;
        // Unlike object estimates, this is exact even with unlimited quota.
        // Zero means no backing allocation, so a capacity-preserving edit is not GC.
        if upcoming != 0 {
            poll_allocation(self.execution, upcoming)?;
        }
        let cancel = self.execution.cancel;
        // SAFETY: staging borrows the same rooted owner and only polls cancellation.
        Ok(unsafe {
            self.execution.heap.edit_ring::<T>(&at, edit, || {
                check_execution_cancel(cancel).map_err(|_| LaneError::Cancelled)
            })
        }?)
    }
}
