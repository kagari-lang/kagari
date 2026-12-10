//! Exact-peak lane replacement without a collector or VM loan during staging.

use std::{ops::Range, ptr};

use kagari_base::cancellation::CancellationToken;

use crate::{
    heap::{GcError, GcHeap, GcSlot, storage::Block},
    native::payload::NativeData,
};

use super::{
    Lane, LaneError, LaneGuard, LaneKind, LanePayload, LaneValue, LaneViews, check_access,
    check_cancel,
};

const CHUNK_BYTES: usize = 4096;

#[derive(Clone, Copy)]
pub(crate) enum ResizeTarget {
    Keep,
    Preserve(usize),
    RebuildU32(usize),
}

impl ResizeTarget {
    fn replacement(self, lane: &Lane) -> Option<(usize, bool)> {
        match self {
            Self::Keep => None,
            Self::Preserve(capacity) => (capacity != lane.capacity).then_some((capacity, false)),
            Self::RebuildU32(capacity) => Some((capacity, true)),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ResizeTargets<'a> {
    Preserve(&'a [Option<usize>]),
    Rebuild(&'a [ResizeTarget]),
}

impl ResizeTargets<'_> {
    fn len(self) -> usize {
        match self {
            Self::Preserve(capacities) => capacities.len(),
            Self::Rebuild(targets) => targets.len(),
        }
    }

    fn at(self, lane: usize) -> ResizeTarget {
        match self {
            Self::Preserve(capacities) => {
                capacities[lane].map_or(ResizeTarget::Keep, ResizeTarget::Preserve)
            }
            Self::Rebuild(targets) => targets[lane],
        }
    }
}

impl LaneViews<'_> {
    pub(crate) fn check_row_after_resize<const N: usize>(
        &self,
        fields: [(usize, LaneValue); N],
        targets: &[ResizeTarget],
    ) -> Result<(), LaneError> {
        self.prepare_row(fields, |index, lane| match targets.get(index) {
            Some(ResizeTarget::Keep) => Ok(lane.capacity),
            Some(ResizeTarget::Preserve(capacity)) => Ok(*capacity),
            _ => Err(LaneError::InvalidValue),
        })
        .map(|_| ())
    }
}

struct Resize {
    additional: usize,
    replaced: usize,
    changed: bool,
}

impl Resize {
    fn estimate(lanes: &[Lane], targets: ResizeTargets<'_>) -> Result<Self, LaneError> {
        if targets.len() != lanes.len() {
            return Err(GcError::InvalidIndex.into());
        }
        let mut resize = Self {
            additional: 0,
            replaced: 0,
            changed: false,
        };
        for (i, lane) in lanes.iter().enumerate() {
            let Some((capacity, rebuild)) = targets.at(i).replacement(lane) else {
                continue;
            };
            lane.check_prefix()?;
            if rebuild && lane.kind != LaneKind::U32 {
                return Err(LaneError::InvalidValue);
            }
            if !rebuild && capacity < lane.len {
                return Err(GcError::InvalidIndex.into());
            }
            let bytes = lane.kind.layout(capacity)?.size();
            resize.additional = resize
                .additional
                .checked_add(bytes)
                .ok_or(GcError::LayoutOverflow)?;
            resize.replaced += lane.bytes();
            resize.changed = true;
        }
        Ok(resize)
    }
}

struct Staging<'a> {
    lanes: &'a mut [Lane],
    targets: ResizeTargets<'a>,
}

impl Staging<'_> {
    fn prepare(
        &mut self,
        cancel: &CancellationToken,
        #[cfg(test)] fail_at: Option<usize>,
    ) -> Result<(), LaneError> {
        #[cfg(test)]
        let mut allocations = 0;
        for (i, lane) in self.lanes.iter_mut().enumerate() {
            let Some((capacity, rebuild)) = self.targets.at(i).replacement(lane) else {
                continue;
            };
            check_cancel(cancel)?;
            let layout = lane.kind.layout(capacity)?;
            if layout.size() == 0 {
                continue;
            }
            #[cfg(test)]
            {
                allocations += 1;
                if fail_at == Some(allocations) {
                    return Err(GcError::AllocationFailure.into());
                }
            }
            let mut next = Block::new(layout)?;
            if rebuild {
                for start in (0..layout.size()).step_by(CHUNK_BYTES) {
                    check_cancel(cancel)?;
                    let count = CHUNK_BYTES.min(layout.size() - start);
                    // SAFETY: the entire chunk is in the new block; zero is a valid u32.
                    unsafe { next.base().add(start).write_bytes(0, count) };
                }
            } else if lane.len != 0 {
                copy_live(lane, &mut next, &mut || check_cancel(cancel))?;
            }
            lane.staged = Some(next);
        }
        check_cancel(cancel)
    }

    fn commit(&mut self) {
        for (i, lane) in self.lanes.iter_mut().enumerate() {
            if let Some((capacity, rebuild)) = self.targets.at(i).replacement(lane) {
                lane.block = lane.staged.take();
                lane.capacity = capacity;
                if rebuild {
                    lane.len = capacity;
                }
            }
        }
    }
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        for lane in &mut *self.lanes {
            lane.staged = None;
        }
    }
}

/// Copy only the initialized runs, in logical order, into the staged prefix.
pub(super) fn copy_live(
    lane: &Lane,
    next: &mut Block,
    check: &mut impl FnMut() -> Result<(), LaneError>,
) -> Result<(), LaneError> {
    let width = lane.kind.width();
    if width == 0 || lane.len == 0 {
        return Ok(());
    }
    let old = lane.block.as_ref().expect("nonempty lane has storage");
    assert!(next.size() / width >= lane.len);
    let chunk_len = CHUNK_BYTES / width;
    let mut to = 0;
    for Range { start, end } in lane.live_ranges() {
        for from in (start..end).step_by(chunk_len) {
            check()?;
            let count = chunk_len.min(end - from);
            // SAFETY: the source runs are initialized and the disjoint staged
            // block fits the full live length. Copy edges with provenance.
            unsafe {
                let src = old.base().add(from * width);
                let dst = next.base().add(to * width);
                if lane.kind == LaneKind::Ref {
                    ptr::copy_nonoverlapping(src.cast::<GcSlot>(), dst.cast::<GcSlot>(), count);
                } else {
                    ptr::copy_nonoverlapping(src, dst, count * width);
                }
            }
            to += count;
        }
    }
    Ok(())
}

pub(crate) struct RebuildLanes<'a> {
    lanes: &'a mut [Lane],
    targets: ResizeTargets<'a>,
    cancel: &'a CancellationToken,
}

impl RebuildLanes<'_> {
    pub(crate) fn old_scalar(
        &self,
        kind: LaneKind,
        lane: usize,
        index: usize,
    ) -> Result<u64, LaneError> {
        let lane = self.lanes.get(lane).ok_or(GcError::InvalidIndex)?;
        if !lane.is_prefix() || !matches!(kind, LaneKind::U32 | LaneKind::I64) || lane.kind != kind
        {
            return Err(LaneError::InvalidValue);
        }
        if index >= lane.len {
            return Err(GcError::InvalidIndex.into());
        }
        Ok(lane.scalar(index))
    }

    fn staged_u32_ptr(&self, lane: usize, index: usize) -> Result<*mut u32, LaneError> {
        let entry = self.lanes.get(lane).ok_or(GcError::InvalidIndex)?;
        let ResizeTarget::RebuildU32(capacity) = self.targets.at(lane) else {
            return Err(LaneError::InvalidValue);
        };
        if index >= capacity {
            return Err(GcError::InvalidIndex.into());
        }
        let block = entry
            .staged
            .as_ref()
            .expect("nonempty rebuilt lane was staged");
        // SAFETY: staging allocated and initialized exactly capacity u32s.
        Ok(unsafe { block.base().cast::<u32>().add(index) })
    }

    pub(crate) fn staged_u32(&self, lane: usize, index: usize) -> Result<u32, LaneError> {
        // SAFETY: the checked pointer refers to an initialized staged element.
        Ok(unsafe { self.staged_u32_ptr(lane, index)?.read() })
    }

    pub(crate) fn set_u32(
        &mut self,
        lane: usize,
        index: usize,
        value: u32,
    ) -> Result<(), LaneError> {
        // SAFETY: this loan is exclusive and the checked pointer is within staging.
        unsafe { self.staged_u32_ptr(lane, index)?.write(value) };
        Ok(())
    }

    pub(crate) fn check_cancel(&self) -> Result<(), LaneError> {
        check_cancel(self.cancel)
    }
}

impl GcHeap {
    /// Additional bytes at the peak; existing blocks are already in live_bytes.
    ///
    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`.
    pub(crate) unsafe fn lane_target_bytes<T: NativeData>(
        &self,
        owner: GcSlot,
        tag: u16,
        guard: Option<&LaneGuard>,
        targets: ResizeTargets<'_>,
    ) -> Result<usize, LaneError> {
        // SAFETY: the caller establishes ownership and liveness.
        let payload = unsafe {
            self.checked_native_slot::<LanePayload<T>>(owner, tag, true)?
                .as_ref()
        };
        check_access(&payload.guard, guard, true)?;
        Ok(Resize::estimate(payload.lanes.entries(), targets)?.additional)
    }

    /// Recheck the estimate after the caller's safepoint and commit atomically.
    /// The rebuild closure has no collector or reentrant VM access.
    ///
    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`.
    pub(crate) unsafe fn resize_lane_targets<T: NativeData, E: From<LaneError>>(
        &mut self,
        owner: GcSlot,
        tag: u16,
        guard: Option<&LaneGuard>,
        targets: ResizeTargets<'_>,
        cancel: &CancellationToken,
        run: impl FnOnce(RebuildLanes<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        // SAFETY: the caller establishes ownership and liveness. Only project
        // the lanes exclusively; the guard may be shared with a guard token.
        let payload = unsafe { self.checked_native_slot::<LanePayload<T>>(owner, tag, true) }
            .map_err(LaneError::from)?
            .as_ptr();
        unsafe { check_access(&(*payload).guard, guard, true)? };
        let lanes = unsafe { (*payload).lanes.entries_mut() };
        let estimate = Resize::estimate(lanes, targets)?;
        if !estimate.changed && matches!(targets, ResizeTargets::Preserve(_)) {
            return Ok(());
        }
        let peak = self
            .admit_bytes(estimate.additional)
            .map_err(LaneError::from)?;
        let mut staged = Staging { lanes, targets };
        staged.prepare(
            cancel,
            #[cfg(test)]
            self.fail_lane_allocation_at.take(),
        )?;
        if matches!(targets, ResizeTargets::Rebuild(_)) {
            run(RebuildLanes {
                lanes: staged.lanes,
                targets,
                cancel,
            })?;
            check_cancel(cancel)?;
        }
        staged.commit();
        self.live_bytes = peak - estimate.replaced;
        Ok(())
    }

    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`.
    pub(crate) unsafe fn lane_resize_bytes<T: NativeData>(
        &self,
        owner: GcSlot,
        tag: u16,
        guard: Option<&LaneGuard>,
        capacities: &[Option<usize>],
    ) -> Result<usize, LaneError> {
        // SAFETY: forwarded owner and guard requirements.
        unsafe {
            self.lane_target_bytes::<T>(owner, tag, guard, ResizeTargets::Preserve(capacities))
        }
    }

    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`.
    pub(crate) unsafe fn resize_lanes<T: NativeData>(
        &mut self,
        owner: GcSlot,
        tag: u16,
        guard: Option<&LaneGuard>,
        capacities: &[Option<usize>],
        cancel: &CancellationToken,
    ) -> Result<(), LaneError> {
        // SAFETY: forwarded owner and guard requirements.
        unsafe {
            self.resize_lane_targets::<T, _>(
                owner,
                tag,
                guard,
                ResizeTargets::Preserve(capacities),
                cancel,
                |_| Ok(()),
            )
        }
    }
}

#[cfg(test)]
mod tests;
