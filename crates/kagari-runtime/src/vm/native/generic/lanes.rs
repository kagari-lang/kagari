//! Scoped storage bindings and non-collecting access to Native payloads.

use std::{array, marker::PhantomData, ops::ControlFlow, slice};

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::TyKind;

use crate::{
    compact::LaneRebuild,
    heap::{
        GcError, GcSlot,
        storage::native::lanes::{
            LaneEntry, LaneError, LaneGuardMode, LaneKind, LaneLayout, LaneValue, LaneViews,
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
    scalar::Scalar,
    vm::check_execution_cancel,
};

use super::{
    GenericCtx, GenericValue, PendingRoot, Scope, ValueData, check_payload, lane_fault,
    poll_allocation, type_mismatch,
};

mod dense;
mod ring;

/// A checked payload layout and a rooted owner, without a live heap loan.
/// Positions are local to this storage. Each operation checks its lane shape,
/// current access guard and exact element type before touching the payload.
pub struct BoundStorage<'scope, T: NativeData> {
    value: GenericValue<'scope>,
    storage: &'scope PreparedStorage,
    payload: PhantomData<fn() -> T>,
}

impl<'scope, T: NativeData> BoundStorage<'scope, T> {
    pub(super) fn descriptor(&self) -> &PreparedStorage {
        self.storage
    }

    /// Reuse the rooted value, for example as a fluent method's result.
    pub fn value(&self) -> GenericValue<'scope> {
        self.value
    }
}

#[derive(Clone, Copy)]
struct Owner<'a> {
    slot: GcSlot,
    storage: &'a PreparedStorage,
}

/// Read-only prefix lanes of one rooted owner during a non-reentrant scan.
/// Only scalar data can be copied out while the heap is borrowed.
pub struct LaneScan<'a> {
    views: LaneViews<'a>,
    storage: &'a PreparedStorage,
    cancel: &'a CancellationToken,
}

impl LaneScan<'_> {
    fn check_prefix(&self, lane: usize) -> Result<(), NativeFault> {
        let kind = self.views.kind(lane)?;
        if self.storage.layouts.get(lane) != Some(&LaneLayout::Prefix(kind)) {
            return Err(LaneError::InvalidValue.into());
        }
        Ok(())
    }

    /// Number of initialized values in the prefix.
    pub fn len(&self, lane: usize) -> Result<usize, NativeFault> {
        self.check_prefix(lane)?;
        Ok(self.views.len(lane)?)
    }

    /// Number of values this prefix can hold without growth.
    pub fn capacity(&self, lane: usize) -> Result<usize, NativeFault> {
        self.check_prefix(lane)?;
        Ok(self.views.capacity(lane)?)
    }

    /// Decode an initialized scalar of the exact declared type.
    pub fn scalar<S: Scalar>(&self, lane: usize, index: usize) -> Result<S, NativeFault> {
        self.check_prefix(lane)?;
        if !matches!(self.storage.lanes[lane].kind(), TyKind::Builtin(b) if *b == S::TYPE) {
            return Err(type_mismatch());
        }
        let bits = match self
            .views
            .lookup(lane, index)?
            .ok_or(GcError::InvalidIndex)?
        {
            LaneEntry::Unit => 0,
            LaneEntry::Scalar(bits) => bits,
            LaneEntry::Ref(_) => return Err(type_mismatch()),
        };
        S::decode(bits).ok_or(NativeFault::InvalidScalar)
    }

    /// Poll long scans without collecting or entering the VM.
    pub fn check_cancel(&self) -> Result<(), NativeFault> {
        check_execution_cancel(self.cancel).map_err(Into::into)
    }
}

impl<'scope, 'vm> GenericCtx<'scope, 'vm> {
    /// Bind the owner's metadata type and exact number of lanes once.
    /// A handle can be used in this scope or its descendants without allocating
    /// an additional root. A non-storage value or a different metadata type or
    /// lane count fails binding. Positions are zero-based within this handle.
    pub fn bind_storage<T: NativeData>(
        &self,
        value: &GenericValue<'_>,
        lane_count: usize,
    ) -> Result<BoundStorage<'scope, T>, NativeFault> {
        let storage = self.storage(value)?;
        let value = self.mint(value.data);
        check_payload::<T>(storage)?;
        if storage.layouts.len() != lane_count || !matches!(value.data.carrier, LaneValue::Ref(_)) {
            return Err(NativeStorageFault::Mismatch.into());
        }
        Ok(BoundStorage {
            value,
            storage,
            payload: PhantomData,
        })
    }

    /// Lend just the owner's fixed-size metadata to a non-reentrant closure.
    pub fn read<T: NativeData, R>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        read: impl FnOnce(&T) -> R,
    ) -> Result<R, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.read_lanes(owner, |data, _| Ok(read(data)))
    }

    /// Mutate only fixed-size, edge-free metadata. The closure cannot allocate
    /// in the VM or reenter it. Logical revisions are explicitly marked.
    pub fn edit<T: NativeData, R>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        edit: impl FnOnce(&mut T) -> R,
    ) -> Result<R, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.edit_lanes(owner, |data, _| Ok(edit(data)))
    }

    /// Number of initialized values in the lane.
    pub fn len<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
    ) -> Result<usize, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.read_lanes::<T, _>(owner, |_, views| Ok(views.len(index)?))
    }

    /// Number of values the lane can hold without growing.
    pub fn capacity<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
    ) -> Result<usize, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.read_lanes::<T, _>(owner, |_, views| Ok(views.capacity(index)?))
    }

    /// Current logical revision, independent of capacity changes.
    pub fn revision<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
    ) -> Result<u64, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.read_lanes::<T, _>(owner, |_, views| Ok(views.revision()))
    }

    /// Advance the logical revision before a structural commit, after all
    /// fallible preparation. Capacity changes never advance it implicitly.
    pub fn mark_structural<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.mark_structural())
    }

    /// Copy an initialized element into this scope without changing the lane.
    pub fn get<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        element: usize,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        self.lookup(owner, lane, element)?
            .ok_or_else(|| GcError::InvalidIndex.into())
    }

    /// Read two prefix (lane, index) pairs from one owner. Reserve roots
    /// together after checking both values. No field is retained on failure.
    pub fn read_pair<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        fields: [(usize, usize); 2],
    ) -> Result<[GenericValue<'scope>; 2], NativeFault> {
        self.lookup_fields(owner, fields, false)?
            .ok_or_else(|| GcError::InvalidIndex.into())
    }

    /// Scan prefix lanes under one read loan. `Break` returns a result with
    /// no new roots. `Continue((index, state))` selects one initialized value
    /// from `lane` for further processing after the loan. References are rooted
    /// in this scope before control returns. Invalid positions and shapes fail.
    pub fn scan_prefix<T: NativeData, B, C>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        scan: impl FnOnce(&LaneScan<'_>) -> Result<ControlFlow<B, (usize, C)>, NativeFault>,
    ) -> Result<ControlFlow<B, (GenericValue<'scope>, C)>, NativeFault> {
        let owner = self.owner(owner)?;
        let kind = self.lane_kind(owner, lane, false)?;
        let cancel = self.execution.cancel;
        let selection = self.read_lanes::<T, _>(owner, |_, views| {
            if views.kind(lane)? != kind {
                return Err(LaneError::InvalidValue.into());
            }
            let reader = LaneScan {
                views,
                storage: owner.storage,
                cancel,
            };
            Ok(match scan(&reader)? {
                ControlFlow::Break(done) => ControlFlow::Break(done),
                ControlFlow::Continue((index, state)) => {
                    let entry = reader
                        .views
                        .lookup(lane, index)?
                        .ok_or(GcError::InvalidIndex)?;
                    ControlFlow::Continue((entry, state))
                }
            })
        })?;
        Ok(match selection {
            ControlFlow::Break(done) => ControlFlow::Break(done),
            ControlFlow::Continue((entry, state)) => {
                let [value] = self.publish_fields(owner, [lane], [entry])?;
                ControlFlow::Continue((value, state))
            }
        })
    }

    /// Read a prefix lane. A missing element returns `None` without reserving
    /// a temporary root. An invalid lane or inactive owner is an error.
    pub fn lookup<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        element: usize,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        self.lookup_element(owner, lane, element, false)
    }

    fn lookup_element<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        element: usize,
        ring: bool,
    ) -> Result<Option<GenericValue<'scope>>, NativeFault> {
        Ok(self
            .lookup_fields(owner, [(lane, element)], ring)?
            .map(|[value]| value))
    }

    fn lookup_fields<T: NativeData, const N: usize>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        fields: [(usize, usize); N],
        ring: bool,
    ) -> Result<Option<[GenericValue<'scope>; N]>, NativeFault> {
        let owner = self.owner(owner)?;
        let mut kinds = [LaneKind::Unit; N];
        for (kind, (lane, _)) in kinds.iter_mut().zip(fields) {
            *kind = self.lane_kind(owner, lane, ring)?;
        }
        let entries = self.read_lanes::<T, _>(owner, |_, views| {
            let mut entries = [LaneEntry::Unit; N];
            for ((entry, (lane, row)), kind) in entries.iter_mut().zip(fields).zip(kinds) {
                let actual = if ring {
                    views.ring_kind(lane)?
                } else {
                    views.kind(lane)?
                };
                if actual != kind {
                    return Err(LaneError::InvalidValue.into());
                }
                let value = if ring {
                    views.ring_lookup(lane, row)?
                } else {
                    views.lookup(lane, row)?
                };
                let Some(value) = value else {
                    return Ok(None);
                };
                *entry = value;
            }
            Ok(Some(entries))
        })?;
        let Some(entries) = entries else {
            return Ok(None);
        };
        self.publish_fields(owner, fields.map(|(lane, _)| lane), entries)
            .map(Some)
    }

    fn publish_fields<const N: usize>(
        &mut self,
        owner: Owner<'_>,
        lanes: [usize; N],
        entries: [LaneEntry; N],
    ) -> Result<[GenericValue<'scope>; N], NativeFault> {
        // The rooted owner keeps every field live. Validate all inputs and
        // reserve every destination together, so a failed read retains nothing.
        let mut refs = 0;
        for entry in entries {
            if let LaneEntry::Ref(slot) = entry {
                if slot.is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                refs += 1;
            }
        }
        let mut next = if refs == 0 {
            0
        } else {
            self.execution.heap.scoped_reserve(refs)?
        };
        Ok(array::from_fn(|i| {
            let carrier = match entries[i] {
                LaneEntry::Unit => LaneValue::Unit,
                LaneEntry::Scalar(bits) => LaneValue::Scalar(bits),
                LaneEntry::Ref(slot) => {
                    let index = next;
                    next += 1;
                    // SAFETY: this reference belongs to the rooted, unchanged
                    // owner. No allocation safepoint, callback or mutation can
                    // run between this read and the reserved root publication.
                    unsafe { self.execution.heap.scoped_set(index, slot) };
                    LaneValue::Ref(index)
                }
            };
            self.mint(ValueData {
                carrier,
                token: owner.storage.tokens[lanes[i]],
            })
        }))
    }

    /// Remove the last element after rooting it in this scope. An empty lane
    /// returns `None`. This operation does not release reserved capacity.
    pub fn pop<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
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
        owner: &BoundStorage<'_, T>,
        lane: usize,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        let value = self.check_lane_input(owner, index, value)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.push(index, value))
    }

    /// Append one element and advance the revision. When full, return
    /// `Some(capacity)` without mutation so the provider can choose growth.
    /// Success returns `None`. The payload loan ends before the caller resumes.
    pub fn push_or_full<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        value: &GenericValue<'_>,
    ) -> Result<Option<usize>, NativeFault> {
        let owner = self.owner(owner)?;
        let kind = self.lane_kind(owner, lane, false)?;
        let full = |views: &LaneViews<'_>| {
            let capacity = views.capacity(lane)?;
            Ok::<_, LaneError>((views.len(lane)? == capacity).then_some(capacity))
        };
        // Retention can walk the Host graph. On a growth path it must run
        // only after successful capacity admission, outside the payload loan.
        if kind == LaneKind::Ref
            && self.execution.host.is_some()
            && let Some(capacity) = self.edit_lanes::<T, _>(owner, |_, views| full(&views))?
        {
            self.checked(value, owner.storage.tokens[lane])?;
            return Ok(Some(capacity));
        }
        let value = self.check_lane_input(owner, lane, value)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| {
            if let Some(capacity) = full(&views)? {
                return Ok(Some(capacity));
            }
            views.push_row([(lane, value)])?;
            Ok(None)
        })
    }

    /// Append one row to distinct lanes of the same owner and advance the
    /// logical revision once. The row must be nonempty, and all selected lanes
    /// must have the same length and enough capacity for one more element.
    /// On failure, no lane or revision changes. This operation does not grow lanes.
    pub fn push_row<T: NativeData, const N: usize>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        fields: [(usize, &GenericValue<'_>); N],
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
        owner: &BoundStorage<'_, T>,
        lane: usize,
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
        owner: &BoundStorage<'_, T>,
        lane: usize,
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
        owner: &BoundStorage<'_, T>,
        lane: usize,
        element: usize,
        value: &GenericValue<'_>,
    ) -> Result<(), NativeFault> {
        if self.replace(owner, lane, element, value)? {
            Ok(())
        } else {
            Err(GcError::InvalidIndex.into())
        }
    }

    /// Replace an element without changing the revision. Return `false` for a
    /// missing position before checking reference retention. The incoming
    /// value must have the lane's exact type and belong to an active scope.
    pub fn replace<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
        element: usize,
        value: &GenericValue<'_>,
    ) -> Result<bool, NativeFault> {
        let owner = self.owner(owner)?;
        let kind = self.lane_kind(owner, lane, false)?;
        // Host checks can walk the object graph. Do not hold the owner loan
        // across that walk, and preserve bounds errors before retention errors.
        if kind == LaneKind::Ref
            && self.execution.host.is_some()
            && !self.edit_lanes::<T, _>(owner, |_, views| Ok(element < views.len(lane)?))?
        {
            return Ok(false);
        }
        let value = self.check_lane_input(owner, lane, value)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.replace(lane, element, value))
    }

    /// Swap two initialized elements within one lane.
    pub fn swap<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        lane: usize,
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
        owner: &BoundStorage<'_, T>,
        lane: usize,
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
        owner: &BoundStorage<'_, T>,
        lane: usize,
        len: usize,
    ) -> Result<(), NativeFault> {
        let owner = self.owner::<T>(owner)?;
        let index = self.lane_index(owner, lane)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.truncate(index, len))
    }

    /// Atomically set exact capacities for the listed lanes. Unlisted lanes are
    /// unchanged. Rejects duplicate positions and shrinking below the live length.
    pub fn resize<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        targets: &[(usize, usize)],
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
        owner: &BoundStorage<'_, T>,
        targets: &[(usize, usize)],
        rebuilt: &[usize],
        fields: [(usize, &GenericValue<'_>); N],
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
        targets: &[(usize, usize)],
        rebuilt: &[usize],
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
    pub fn with_exclusive<T: NativeData, R>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        self.with_lane_guard::<T, _>(owner, LaneGuardMode::Exclusive, run)
    }

    /// Permit reentrant reads of this owner but reject all writes while probing.
    /// The guard releases on success, failure or unwind.
    pub fn with_probe<T: NativeData, R>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        self.with_lane_guard::<T, _>(owner, LaneGuardMode::Probe, run)
    }

    fn with_lane_guard<T: NativeData, R>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        mode: LaneGuardMode,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        let owner = self.owner::<T>(owner)?;
        // SAFETY: the enclosing root scope stays live until this local guard drops.
        let guard = unsafe {
            self.execution
                .heap
                .enter_lane_guard::<T>(owner.slot, owner.storage.tag, mode)
        }
        .map_err(lane_fault)?;
        let scope = Scope::new(Some(&self.scope), Some((owner.slot, &guard)))?;
        Self::run_temp_scope(
            self.execution,
            self.prepared,
            self.selected,
            self.bases,
            scope,
            run,
        )
    }

    fn owner<'a, T: NativeData>(
        &self,
        owner: &BoundStorage<'a, T>,
    ) -> Result<Owner<'a>, NativeFault> {
        let LaneValue::Ref(index) = self.carrier(&owner.value)? else {
            return Err(NativeStorageFault::Mismatch.into());
        };
        Ok(Owner {
            slot: self.execution.heap.scoped_slot(index),
            storage: owner.storage,
        })
    }

    fn lane_index(&self, owner: Owner<'_>, index: usize) -> Result<usize, NativeFault> {
        self.lane_kind(owner, index, false)?;
        Ok(index)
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
        read: impl FnOnce(&T, LaneViews<'_>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        let guard = self.scope.guard(owner.slot);
        // SAFETY: scope checking proved the owner root is still live. The
        // closure has no VM access, and any scoped slots it uses are reserved.
        unsafe {
            self.execution
                .heap
                .read_lane_native(owner.slot, owner.storage.tag, guard, read)
        }
        .map_err(lane_fault)?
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
        fields: [(usize, &GenericValue<'_>); N],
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
            root.execution
                .heap
                .edit_lane_native::<T, _>(owner.slot, tag, guard, |_, views| {
                    read.extract(views, index, kind, out, cancel)
                })
        }
        .and_then(|result| result)
        .map_err(lane_fault)?;
        let Some(carrier) = carrier else {
            return Ok(None);
        };
        if let LaneValue::Ref(index_out) = carrier {
            if root.execution.heap.scoped_slot(index_out).is_null() {
                return Err(GcError::InvalidSlot.into());
            }
            root.keep();
        }
        Ok(Some(ValueData {
            carrier,
            token: owner.storage.tokens[index],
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
    Pop,
    Remove(usize),
    RingPop(bool),
}

impl LaneRead {
    fn is_ring(&self) -> bool {
        matches!(self, Self::RingPop(_))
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
            Self::Pop => views.pop(index, out),
            Self::Remove(element) => views.remove(index, element, out, cancel),
            Self::RingPop(front) => views.ring_pop(index, front, out),
        }
    }
}

fn wrong_lane() -> NativeFault {
    NativeFault::Failed("invalid or duplicate generic Native lane position")
}

#[cfg(test)]
mod tests;
