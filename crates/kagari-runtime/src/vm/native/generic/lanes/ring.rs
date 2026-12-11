//! Provider access to logical ring lanes without exposing physical positions.

use crate::{
    heap::storage::native::lanes::{
        LaneError,
        ring::{RingEdit, RingLane},
    },
    native::payload::NativeData,
    vm::check_execution_cancel,
};

use super::{GenericCtx, GenericValue, LaneId, LaneRead, NativeFault, Owner, poll_allocation};

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Resolve a ring lane in this exact managed owner. Prefix lane operations
    /// do not accept this credential.
    pub fn ring_lane(
        &self,
        owner: &GenericValue<'_>,
        index: usize,
    ) -> Result<LaneId<'scope>, NativeFault> {
        self.lane_credential(owner, index, true)
    }

    /// Number of live elements in the ring.
    pub fn ring_len<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<usize, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.checked_lane_kind(owner, lane, true)?;
        self.read_lanes::<T, _>(owner, |_, views| views.ring_len(lane.index))
    }

    /// Current logical revision. Capacity changes do not advance it.
    pub fn ring_revision<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<u64, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.checked_lane_kind(owner, lane, true)?;
        self.read_lanes::<T, _>(owner, |_, views| {
            views.ring_kind(lane.index)?;
            Ok(views.revision())
        })
    }

    /// Copy a live element at a zero-based offset from the front into this scope.
    pub fn ring_get<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        element: usize,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.checked_lane_kind(owner, lane, true)?;
        let data = self.take_lane_value::<T>(owner, lane.index, LaneRead::RingGet(element))?;
        Ok(self.mint(data.expect("ring get returns a value or fails")))
    }

    /// Keep at least `capacity` slots. Any growth linearizes the live elements
    /// in a staged block; on failure the original ring is unchanged.
    pub fn ring_reserve<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        capacity: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.run_ring_edit::<T>(owner, lane, RingEdit::Reserve(capacity))
    }

    /// Push at the front if `front`, otherwise at the back. Any required growth
    /// commits together with the insertion and a single revision advance.
    pub fn ring_push<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        value: &GenericValue<'_>,
        front: bool,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.checked_lane_kind(owner, lane, true)?;
        let value = self.check_lane_input(owner, lane.index, value)?;
        self.run_ring_edit::<T>(owner, lane, RingEdit::Push { front, value })
    }

    /// Remove from the requested end, first rooting any reference result in
    /// this scope. An empty ring returns `None` without advancing revision.
    pub fn ring_pop<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        front: bool,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.checked_lane_kind(owner, lane, true)?;
        if self.edit_lanes::<T, _>(owner, |_, views| views.ring_len(lane.index))? == 0 {
            return Ok(None);
        }
        Ok(self
            .take_lane_value::<T>(owner, lane.index, LaneRead::RingPop(front))?
            .map(|data| self.mint(data)))
    }

    /// Drop all live elements, advancing revision and keeping capacity.
    pub fn ring_clear<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.checked_lane_kind(owner, lane, true)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.ring_clear(lane.index))
    }

    fn run_ring_edit<T: NativeData>(
        &mut self,
        owner: Owner<'_>,
        lane: LaneId<'_>,
        edit: RingEdit,
    ) -> Result<(), NativeFault> {
        let at = RingLane {
            owner: owner.slot,
            tag: owner.storage.tag,
            guard: self.scope.guard(owner.slot),
            index: lane.index,
            kind: self.checked_lane_kind(owner, lane, true)?,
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
