//! Owner-bound lane credentials and non-collecting access to Native payloads.

use std::slice;

use kagari_base::cancellation::CancellationToken;

use crate::{
    compact::LaneRebuild,
    heap::{
        GcError, GcSlot,
        storage::native::lanes::{
            LaneError, LaneGuardMode, LaneKind, LaneLayout, LaneValue, LaneViews,
            resize::{ResizeTarget, ResizeTargets},
        },
    },
    native::{
        binding::{
            NativeFault,
            storage::{NativeStorageFault, PreparedStorage},
        },
        payload::NativeData,
    },
};

use super::{
    GenericCtx, GenericValue, LaneId, PendingRoot, ValueData, check_payload, lane_fault,
    poll_allocation,
};

mod ring;

#[derive(Clone, Copy)]
struct Owner<'a> {
    slot: GcSlot,
    storage: &'a PreparedStorage,
}

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Resolve a zero-based lane in this exact managed owner.
    pub fn lane(
        &self,
        owner: &GenericValue<'_>,
        index: usize,
    ) -> Result<LaneId<'scope>, NativeFault> {
        self.lane_credential(owner, index, false)
    }

    fn lane_credential(
        &self,
        owner: &GenericValue<'_>,
        index: usize,
        ring: bool,
    ) -> Result<LaneId<'scope>, NativeFault> {
        let (root, resolved) = self.lane_owner(owner)?;
        self.lane_kind(resolved, index, ring)?;
        Ok(LaneId {
            owner: root,
            index,
            scope: self.scope.id,
            brand: Default::default(),
        })
    }

    /// Verify a lane credential supplied to a provider helper against the
    /// helper's expected owner and lane position, even if several lanes share a type.
    pub fn check_lane(
        &self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        index: usize,
    ) -> Result<(), NativeFault> {
        let (_, owner) = self.lane_owner(owner)?;
        self.lane_index(owner, lane)?;
        if lane.index != index {
            return Err(wrong_lane());
        }
        Ok(())
    }

    /// Lend just the owner's fixed-size metadata to a non-reentrant closure.
    pub fn read<T: NativeData, R>(
        &mut self,
        owner: &GenericValue<'_>,
        read: impl FnOnce(&T) -> R,
    ) -> Result<R, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.read_lanes(owner, |data, _| Ok(read(data)))
    }

    /// Mutate only fixed-size, edge-free metadata. The closure cannot allocate
    /// in the VM or reenter it. Logical revisions are explicitly marked.
    pub fn edit<T: NativeData, R>(
        &mut self,
        owner: &GenericValue<'_>,
        edit: impl FnOnce(&mut T) -> R,
    ) -> Result<R, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.edit_lanes(owner, |data, _| Ok(edit(data)))
    }

    /// Number of initialized values in the lane.
    pub fn len<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<usize, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.read_lanes::<T, _>(owner, |_, views| views.len(index))
    }

    /// Number of values the lane can hold without growing.
    pub fn capacity<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<usize, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.read_lanes::<T, _>(owner, |_, views| views.capacity(index))
    }

    /// Current logical revision, independent of capacity changes.
    pub fn revision<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
    ) -> Result<u64, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.read_lanes::<T, _>(owner, |_, views| Ok(views.revision()))
    }

    /// Advance the logical revision before a structural commit, after all
    /// fallible preparation. Capacity changes never advance it implicitly.
    pub fn mark_structural<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.mark_structural())
    }

    /// Copy an initialized element into this scope without changing the lane.
    pub fn get<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        element: usize,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        let data = self.take_lane_value::<T>(owner, index, LaneRead::Get(element))?;
        Ok(self.mint(data.expect("lane get returns a value or fails")))
    }

    /// Remove the last element after rooting it in this scope. An empty lane
    /// returns `None`. This operation does not release reserved capacity.
    pub fn pop<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        Ok(self
            .take_lane_value::<T>(owner, index, LaneRead::Pop)?
            .map(|data| self.mint(data)))
    }

    /// Append a value of the lane's exact type. Capacity must already be available.
    pub fn push<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        let value = self.check_lane_input(owner, index, value)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.push(index, value))
    }

    /// Append one row to distinct lanes of the same owner and advance the
    /// logical revision once. The row must be nonempty, and all selected lanes
    /// must have the same length and enough capacity for one more element.
    /// On failure, no lane or revision changes. This operation does not grow lanes.
    pub fn push_row<T: NativeData, const N: usize>(
        &mut self,
        owner: &GenericValue<'_>,
        fields: [(LaneId<'_>, &GenericValue<'_>); N],
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let inputs = self.check_row_inputs(owner, fields)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.push_row(inputs))
    }

    /// Insert at `element <= len`, shifting the suffix right in existing capacity.
    /// Success advances the logical revision once. Failure leaves the lane and
    /// revision unchanged. This operation never grows the lane or collects.
    pub fn insert<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        element: usize,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        let value = self.check_lane_input(owner, index, value)?;
        let cancel = self.execution.cancel;
        self.edit_lanes::<T, _>(owner, |_, mut views| {
            views.insert(index, element, value, cancel)
        })
    }

    /// Remove an element, shifting the suffix left and keeping capacity.
    /// An out-of-bounds position returns `None` without advancing revision.
    /// Success advances the revision once and roots any returned reference
    /// in this scope. Failure leaves the lane and revision unchanged.
    pub fn remove<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        element: usize,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        if self.lane_kind(owner, index, false)? == LaneKind::Ref
            && !self.edit_lanes::<T, _>(owner, |_, views| Ok(element < views.len(index)?))?
        {
            return Ok(None);
        }
        Ok(self
            .take_lane_value::<T>(owner, index, LaneRead::Remove(element))?
            .map(|data| self.mint(data)))
    }

    /// Replace an initialized element with a value of the lane's exact type.
    pub fn set<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        element: usize,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        let value = self.check_lane_input(owner, index, value)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.set(index, element, value))
    }

    /// Swap two initialized elements within one lane.
    pub fn swap<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        a: usize,
        b: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.swap(index, a, b))
    }

    /// Swap two initialized elements and advance revision once if the indexes
    /// differ. Both indexes are checked even for a self-swap; failures do not
    /// change the lane or revision.
    pub fn swap_structural<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        a: usize,
        b: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.swap_structural(index, a, b))
    }

    /// Drop values after the requested length, keeping the existing capacity.
    pub fn truncate<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
        len: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.truncate(index, len))
    }

    /// Drop all lane values, keeping the existing capacity.
    pub fn clear<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        lane: LaneId<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.clear(index))
    }

    /// Atomically set exact capacities for the listed lanes. Unlisted lanes are
    /// unchanged. Rejects duplicate credentials and shrinking below the live length.
    pub fn resize<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        targets: &[(LaneId<'_>, usize)],
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let mut capacities = Vec::new();
        capacities
            .try_reserve_exact(owner.storage.lanes.len())
            .map_err(|_| GcError::AllocationFailure)?;
        capacities.resize(owner.storage.lanes.len(), None);
        for &(lane, capacity) in targets {
            let index = self.lane_index(owner, lane)?;
            if capacities[index].replace(capacity).is_some() {
                return Err(wrong_lane());
            }
        }
        let guard = self.scope.guard(owner.slot);
        let tag = owner.storage.tag;
        // SAFETY: the owner remains rooted in an active scope, including across GC.
        let upcoming = unsafe {
            self.execution
                .heap
                .lane_resize_bytes::<T>(owner.slot, tag, guard, &capacities)
        }
        .map_err(lane_fault)?;
        // Exact backing bytes: zero means unchanged capacity or release only,
        // not the unlimited-quota sentinel used by object allocation estimates.
        if upcoming != 0 {
            poll_allocation(self.execution, upcoming)?;
        }
        // SAFETY: the same rooted owner and guard are live. Staging cannot collect.
        unsafe {
            self.execution.heap.resize_lanes::<T>(
                owner.slot,
                tag,
                guard,
                &capacities,
                self.execution.cancel,
            )
        }
        .map_err(lane_fault)
    }

    /// Atomically replace the requested capacities, rebuild selected `u32`
    /// lanes, and append one row. Rebuilt lanes start zeroed, with length
    /// equal to the target capacity, even for an unchanged capacity. Other
    /// lanes preserve their initialized values.
    ///
    /// Row lanes must be distinct, have a common length, and cannot be
    /// rebuilt. The closure runs after peak admission, without VM access.
    /// A fault or cancellation discards staged edits. Success advances the
    /// logical revision once.
    pub fn resize_rebuild_u32_and_push_row<T: NativeData, const N: usize>(
        &mut self,
        owner: &GenericValue<'_>,
        targets: &[(LaneId<'_>, usize)],
        rebuilt: &[LaneId<'_>],
        fields: [(LaneId<'_>, &GenericValue<'_>); N],
        rebuild: impl FnOnce(&mut LaneRebuild<'_>) -> Result<(), NativeFault>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let plan = self.rebuild_plan(owner, targets, rebuilt)?;
        let inputs = self.check_row_inputs(owner, fields)?;
        self.edit_lanes::<T, _>(owner, |_, views| {
            views.check_row_after_resize(inputs, &plan)
        })?;
        self.run_rebuild::<T>(owner, &plan, rebuild)?;
        // Only capacities of row lanes could have changed; those were checked
        // against the plan. No reentry or root change can invalidate the inputs.
        self.edit_lanes::<T, _>(owner, |_, mut views| views.push_row(inputs))
    }

    fn rebuild_plan(
        &self,
        owner: Owner<'_>,
        targets: &[(LaneId<'_>, usize)],
        rebuilt: &[LaneId<'_>],
    ) -> Result<Vec<ResizeTarget>, NativeFault> {
        let mut plan = Vec::new();
        plan.try_reserve_exact(owner.storage.lanes.len())
            .map_err(|_| GcError::AllocationFailure)?;
        plan.resize(owner.storage.lanes.len(), ResizeTarget::Keep);
        for &(lane, capacity) in targets {
            let index = self.lane_index(owner, lane)?;
            if !matches!(plan[index], ResizeTarget::Keep) {
                return Err(wrong_lane());
            }
            plan[index] = ResizeTarget::Preserve(capacity);
        }
        for &lane in rebuilt {
            let index = self.lane_index(owner, lane)?;
            let ResizeTarget::Preserve(capacity) = plan[index] else {
                return Err(wrong_lane());
            };
            if self.lane_kind(owner, index, false)? != LaneKind::U32 {
                return Err(lane_fault(LaneError::InvalidValue));
            }
            plan[index] = ResizeTarget::RebuildU32(capacity);
        }
        Ok(plan)
    }

    fn run_rebuild<T: NativeData>(
        &mut self,
        owner: Owner<'_>,
        plan: &[ResizeTarget],
        rebuild: impl FnOnce(&mut LaneRebuild<'_>) -> Result<(), NativeFault>,
    ) -> Result<(), NativeFault> {
        let targets = ResizeTargets::Rebuild(plan);
        let guard = self.scope.guard(owner.slot);
        let tag = owner.storage.tag;
        // SAFETY: the owner remains rooted and the estimate does not retain a loan.
        let upcoming = unsafe {
            self.execution
                .heap
                .lane_target_bytes::<T>(owner.slot, tag, guard, targets)
        }
        .map_err(lane_fault)?;
        // A zero-byte rebuild only edits or releases existing storage.
        if upcoming != 0 {
            poll_allocation(self.execution, upcoming)?;
        }
        // SAFETY: the same rooted owner and guard are live. The closure can
        // access only the checked scalar loan, not the active execution.
        unsafe {
            self.execution.heap.resize_lane_targets::<T, _>(
                owner.slot,
                tag,
                guard,
                targets,
                self.execution.cancel,
                |lanes| rebuild(&mut LaneRebuild(lanes)),
            )
        }
    }

    /// Exclude reentrant access to this owner. Only the closure and its child
    /// scopes can access it. The guard releases on success, failure or unwind.
    pub fn with_exclusive<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        run: impl for<'inner> FnOnce(
            &mut GenericCtx<'inner, 'vm>,
        ) -> Result<Option<GenericValue<'inner>>, NativeFault>,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        self.with_lane_guard::<T>(owner, LaneGuardMode::Exclusive, run)
    }

    /// Permit reentrant reads of this owner but reject all writes while probing.
    /// The guard releases on success, failure or unwind.
    pub fn with_probe<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        run: impl for<'inner> FnOnce(
            &mut GenericCtx<'inner, 'vm>,
        ) -> Result<Option<GenericValue<'inner>>, NativeFault>,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        self.with_lane_guard::<T>(owner, LaneGuardMode::Probe, run)
    }

    fn with_lane_guard<T: NativeData>(
        &mut self,
        owner: &GenericValue<'_>,
        mode: LaneGuardMode,
        run: impl for<'inner> FnOnce(
            &mut GenericCtx<'inner, 'vm>,
        ) -> Result<Option<GenericValue<'inner>>, NativeFault>,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        // SAFETY: the enclosing root scope stays live until this local guard drops.
        let guard = unsafe {
            self.execution
                .heap
                .enter_lane_guard::<T>(owner.slot, owner.storage.tag, mode)
        }
        .map_err(lane_fault)?;
        self.with_promoted_value(Some((owner.slot, &guard)), run)
    }

    fn lane_owner<'a>(
        &self,
        owner: &'a GenericValue<'_>,
    ) -> Result<(usize, Owner<'a>), NativeFault> {
        let LaneValue::Ref(index) = self.carrier(owner)? else {
            return Err(NativeStorageFault::Mismatch.into());
        };
        let storage = owner
            .data
            .storage
            .as_deref()
            .ok_or(NativeStorageFault::Mismatch)?;
        Ok((
            index,
            Owner {
                slot: self.execution.heap.scoped_slot(index),
                storage,
            },
        ))
    }

    fn owner<'a, T: NativeData>(
        &self,
        owner: &'a GenericValue<'_>,
    ) -> Result<Owner<'a>, NativeFault> {
        let (_, owner) = self.lane_owner(owner)?;
        check_payload::<T>(owner.storage)?;
        Ok(owner)
    }

    fn lane_index(&self, owner: Owner<'_>, lane: LaneId<'_>) -> Result<usize, NativeFault> {
        self.checked_lane_kind(owner, lane, false)?;
        Ok(lane.index)
    }

    fn checked_lane_kind(
        &self,
        owner: Owner<'_>,
        lane: LaneId<'_>,
        ring: bool,
    ) -> Result<LaneKind, NativeFault> {
        if !self.scope.active(lane.scope)
            || self.execution.heap.scoped_slot(lane.owner) != owner.slot
        {
            return Err(wrong_lane());
        }
        self.lane_kind(owner, lane.index, ring)
    }

    fn lane_kind(
        &self,
        owner: Owner<'_>,
        index: usize,
        ring: bool,
    ) -> Result<LaneKind, NativeFault> {
        match owner.storage.layouts.get(index) {
            Some(&LaneLayout::Ring(kind)) if ring => Ok(kind),
            Some(&LaneLayout::Prefix(kind)) if !ring => Ok(kind),
            Some(_) => Err(NativeFault::Failed(
                "generic Native lane has the wrong shape",
            )),
            None => Err(GcError::InvalidIndex.into()),
        }
    }

    fn read_lanes<T: NativeData, R>(
        &mut self,
        owner: Owner<'_>,
        read: impl FnOnce(&T, LaneViews<'_>) -> Result<R, LaneError>,
    ) -> Result<R, NativeFault> {
        let guard = self.scope.guard(owner.slot);
        // SAFETY: scope checking proved the owner root is still live. The
        // closure has no VM access, and any scoped slots it uses are reserved.
        unsafe {
            self.execution
                .heap
                .read_lane_native(owner.slot, owner.storage.tag, guard, read)
        }
        .and_then(|result| result)
        .map_err(lane_fault)
    }

    fn edit_lanes<T: NativeData, R>(
        &mut self,
        owner: Owner<'_>,
        edit: impl FnOnce(&mut T, LaneViews<'_>) -> Result<R, LaneError>,
    ) -> Result<R, NativeFault> {
        let guard = self.scope.guard(owner.slot);
        // SAFETY: scope checking proved the owner root is still live. Input
        // reference values have been checked and are rooted; no VM can reenter.
        unsafe {
            self.execution
                .heap
                .edit_lane_native(owner.slot, owner.storage.tag, guard, edit)
        }
        .and_then(|result| result)
        .map_err(lane_fault)
    }

    fn check_lane_input(
        &self,
        owner: Owner<'_>,
        index: usize,
        value: &GenericValue<'_>,
    ) -> Result<LaneValue, NativeFault> {
        let carrier = self.checked(value, owner.storage.tokens[index])?;
        if let LaneValue::Ref(index) = carrier {
            let slot = self.execution.heap.scoped_slot(index);
            let slots = slice::from_ref(&slot);
            self.execution.reject_host_storage(slots)?;
            self.execution.check_parkable(slots, false)?;
        }
        Ok(carrier)
    }

    fn check_row_inputs<const N: usize>(
        &self,
        owner: Owner<'_>,
        fields: [(LaneId<'_>, &GenericValue<'_>); N],
    ) -> Result<[(usize, LaneValue); N], NativeFault> {
        let mut inputs = [(0, LaneValue::Unit); N];
        for ((lane, value), input) in fields.into_iter().zip(&mut inputs) {
            let index = self.lane_index(owner, lane)?;
            *input = (index, self.check_lane_input(owner, index, value)?);
        }
        Ok(inputs)
    }

    fn take_lane_value<T: NativeData>(
        &mut self,
        owner: Owner<'_>,
        index: usize,
        read: LaneRead,
    ) -> Result<Option<ValueData>, NativeFault> {
        let guard = self.scope.guard(owner.slot);
        let kind = self.lane_kind(owner, index, read.is_ring())?;
        let cancel = self.execution.cancel;
        let mut root = PendingRoot::new(self.execution, kind == LaneKind::Ref)?;
        let out = root.index;
        let tag = owner.storage.tag;

        // SAFETY: the owner is in an active root slot. The optional destination
        // was reserved before borrowing and remains valid until this loan ends.
        let carrier = unsafe {
            match read {
                LaneRead::Get(_) | LaneRead::RingGet(_) => root
                    .execution
                    .heap
                    .read_lane_native::<T, _>(owner.slot, tag, guard, |_, views| {
                        read.extract(views, index, kind, out, cancel)
                    }),
                LaneRead::Pop | LaneRead::Remove(_) | LaneRead::RingPop(_) => root
                    .execution
                    .heap
                    .edit_lane_native::<T, _>(owner.slot, tag, guard, |_, views| {
                        read.extract(views, index, kind, out, cancel)
                    }),
            }
        }
        .and_then(|result| result)
        .map_err(lane_fault)?;
        let Some(carrier) = carrier else {
            return Ok(None);
        };
        let storage = if let LaneValue::Ref(index_out) = carrier {
            if root.execution.heap.scoped_slot(index_out).is_null() {
                return Err(GcError::InvalidSlot.into());
            }
            root.keep();
            root.execution
                .image
                .native_storage()
                .generic(&owner.storage.lanes[index])
                .cloned()
        } else {
            None
        };
        Ok(Some(ValueData {
            carrier,
            token: owner.storage.tokens[index],
            storage,
        }))
    }
}

impl LaneRebuild<'_> {
    /// Read an initialized `u32` from the original lane at this owner position.
    pub fn old_u32(&self, lane: usize, index: usize) -> Result<u32, NativeFault> {
        Ok(self.0.old_scalar(LaneKind::U32, lane, index)? as u32)
    }

    /// Read an initialized `i64` from the original lane at this owner position.
    pub fn old_i64(&self, lane: usize, index: usize) -> Result<i64, NativeFault> {
        Ok(self.0.old_scalar(LaneKind::I64, lane, index)? as i64)
    }

    /// Read a staged `u32` from an approved rebuilt lane at this owner position.
    pub fn staged_u32(&self, lane: usize, index: usize) -> Result<u32, NativeFault> {
        Ok(self.0.staged_u32(lane, index)?)
    }

    /// Write a staged `u32` in an approved rebuilt lane at this owner position.
    pub fn set_u32(&mut self, lane: usize, index: usize, value: u32) -> Result<(), NativeFault> {
        Ok(self.0.set_u32(lane, index, value)?)
    }

    /// Check cancellation without collecting or reentering the VM.
    pub fn check_cancel(&self) -> Result<(), NativeFault> {
        Ok(self.0.check_cancel()?)
    }
}

impl From<LaneError> for NativeFault {
    fn from(error: LaneError) -> Self {
        lane_fault(error)
    }
}

enum LaneRead {
    Get(usize),
    Pop,
    Remove(usize),
    RingGet(usize),
    RingPop(bool),
}

impl LaneRead {
    fn is_ring(&self) -> bool {
        matches!(self, Self::RingGet(_) | Self::RingPop(_))
    }

    fn extract(
        self,
        mut views: LaneViews<'_>,
        index: usize,
        kind: LaneKind,
        out: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<Option<LaneValue>, LaneError> {
        let actual = if self.is_ring() {
            views.ring_kind(index)?
        } else {
            views.kind(index)?
        };
        if actual != kind {
            return Err(LaneError::InvalidValue);
        }
        match self {
            Self::Get(element) => views.get(index, element, out).map(Some),
            Self::Pop => views.pop(index, out),
            Self::Remove(element) => views.remove(index, element, out, cancel),
            Self::RingGet(element) => views.ring_get(index, element, out).map(Some),
            Self::RingPop(front) => views.ring_pop(index, front, out),
        }
    }
}

fn wrong_lane() -> NativeFault {
    NativeFault::Failed("generic Native lane belongs to a different owner, position or scope")
}

#[cfg(test)]
mod tests;
