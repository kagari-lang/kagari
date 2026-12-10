//! Checked logical ring access and non-collecting staged growth.

use std::alloc::Layout;

use crate::{
    heap::{GcError, GcHeap, GcSlot, storage::Block},
    native::payload::NativeData,
};

use super::{
    Lane, LaneAccess, LaneEntry, LaneError, LaneGuard, LaneKind, LanePayload, LaneValue, LaneViews,
    check_access, resize::copy_live,
};

pub(crate) struct RingLane<'guard> {
    pub(crate) owner: GcSlot,
    pub(crate) tag: u16,
    pub(crate) guard: Option<&'guard LaneGuard>,
    pub(crate) index: usize,
    pub(crate) kind: LaneKind,
}

#[derive(Clone, Copy)]
pub(crate) enum RingEdit {
    Reserve(usize),
    Push { front: bool, value: LaneValue },
}

struct Push {
    index: usize,
    entry: LaneEntry,
    revision: u64,
}

struct RingPlan {
    capacity: usize,
    growth: Option<Layout>,
    head: usize,
    len: usize,
    push: Option<Push>,
}

impl RingPlan {
    fn prepare(
        lane: &Lane,
        edit: RingEdit,
        revision: u64,
        scoped: &[GcSlot],
    ) -> Result<Self, LaneError> {
        let old_head = lane.ring_head.ok_or(LaneError::InvalidValue)?;
        let capacity = match edit {
            RingEdit::Reserve(min) => lane.capacity.max(min),
            RingEdit::Push { .. } => lane.ring_push_capacity()?,
        };
        let growth = (capacity != lane.capacity)
            .then(|| lane.kind.layout(capacity))
            .transpose()?;
        let mut head = if growth.is_some() { 0 } else { old_head };
        let mut len = lane.len;
        let push = match edit {
            RingEdit::Reserve(_) => None,
            RingEdit::Push { front, value } => {
                let entry = lane.prepare(value, scoped)?;
                if matches!(entry, LaneEntry::Ref(slot) if slot.is_null()) {
                    return Err(GcError::InvalidSlot.into());
                }
                let revision = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
                let index = if front && len != 0 {
                    head = head.checked_sub(1).unwrap_or(capacity - 1);
                    head
                } else {
                    ring_index(head, len, capacity)
                };
                len += 1; // ring_push_capacity verified len + 1 fits.
                Some(Push {
                    index,
                    entry,
                    revision,
                })
            }
        };
        Ok(Self {
            capacity,
            growth,
            head,
            len,
            push,
        })
    }

    fn commit(self, lane: &mut Lane, revision: &mut u64, staged: Option<Block>) {
        if self.growth.is_some() {
            lane.block = staged;
            lane.capacity = self.capacity;
        }
        if let Some(push) = self.push {
            // SAFETY: preparation checked the carrier and found a free slot
            // in the committed capacity. There is no safepoint in this edit.
            unsafe { lane.write_prepared(push.index, push.entry) };
            *revision = push.revision;
        }
        lane.ring_head = Some(self.head);
        lane.len = self.len;
    }
}

/// Map a logical offset below capacity without overflowing `head + offset`.
fn ring_index(head: usize, offset: usize, capacity: usize) -> usize {
    let until_wrap = capacity - head;
    if offset < until_wrap {
        head + offset
    } else {
        offset - until_wrap
    }
}

fn ring_lane<T: NativeData>(payload: &LanePayload<T>, at: &RingLane<'_>) -> Result<(), LaneError> {
    let lane = payload
        .lanes
        .entries()
        .get(at.index)
        .ok_or(GcError::InvalidIndex)?;
    if lane.is_prefix() || lane.kind != at.kind {
        return Err(LaneError::InvalidValue);
    }
    Ok(())
}

impl Lane {
    fn ring_push_capacity(&self) -> Result<usize, GcError> {
        let needed = self.len.checked_add(1).ok_or(GcError::LayoutOverflow)?;
        if needed <= self.capacity {
            return Ok(self.capacity);
        }
        let width = self.kind.width();
        let max = (isize::MAX as usize)
            .checked_div(width)
            .unwrap_or(usize::MAX);
        Ok(needed.max(self.capacity.saturating_mul(2).min(max)))
    }

    fn ring_value(
        &self,
        head: usize,
        element: usize,
        out: Option<usize>,
        scoped: &mut [GcSlot],
    ) -> Result<LaneValue, LaneError> {
        assert!(self.ring_head == Some(head) && element < self.len);
        let index = ring_index(head, element, self.capacity);
        match self.kind {
            LaneKind::Unit => Ok(LaneValue::Unit),
            LaneKind::Ref => {
                let out = out.ok_or(LaneError::InvalidValue)?;
                // SAFETY: the logical index is live and maps to this slot.
                let slot = unsafe { self.refs_at(index..index + 1) }[0];
                if slot.is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                *scoped.get_mut(out).ok_or(GcError::InvalidIndex)? = slot;
                Ok(LaneValue::Ref(out))
            }
            // SAFETY: the physical index maps to this live scalar.
            _ => Ok(LaneValue::Scalar(unsafe { self.scalar_at(index) })),
        }
    }
}

impl LaneViews<'_> {
    fn ring(&self, lane: usize) -> Result<&Lane, LaneError> {
        let lane = self.entries().get(lane).ok_or(GcError::InvalidIndex)?;
        lane.ring_head.ok_or(LaneError::InvalidValue)?;
        Ok(lane)
    }

    pub(crate) fn ring_len(&self, lane: usize) -> Result<usize, LaneError> {
        Ok(self.ring(lane)?.len)
    }

    pub(crate) fn ring_kind(&self, lane: usize) -> Result<LaneKind, LaneError> {
        Ok(self.ring(lane)?.kind)
    }

    pub(crate) fn ring_get(
        &mut self,
        lane: usize,
        element: usize,
        out: Option<usize>,
    ) -> Result<LaneValue, LaneError> {
        let lane = match &self.access {
            LaneAccess::Read(lanes, _) => lanes.get(lane),
            LaneAccess::Write(lanes, _) => lanes.get(lane),
        }
        .ok_or(GcError::InvalidIndex)?;
        let head = lane.ring_head.ok_or(LaneError::InvalidValue)?;
        if element >= lane.len {
            return Err(GcError::InvalidIndex.into());
        }
        lane.ring_value(head, element, out, self.scoped)
    }

    pub(crate) fn ring_pop(
        &mut self,
        lane: usize,
        front: bool,
        out: Option<usize>,
    ) -> Result<Option<LaneValue>, LaneError> {
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        let lane = lanes.get_mut(lane).ok_or(GcError::InvalidIndex)?;
        let head = lane.ring_head.ok_or(LaneError::InvalidValue)?;
        let Some(len) = lane.len.checked_sub(1) else {
            return Ok(None);
        };
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        let element = if front { 0 } else { len };
        let new_head = if len == 0 {
            0
        } else if front {
            ring_index(head, 1, lane.capacity)
        } else {
            head
        };
        let index = ring_index(head, element, lane.capacity);
        // The reference (if any) enters the scoped root before its edge is removed.
        let value = lane.ring_value(head, element, out, self.scoped)?;
        if lane.kind == LaneKind::Ref {
            // SAFETY: the slot is still live and in bounds; no safepoint can
            // observe this cleared slot before the head and length commit.
            unsafe { lane.write_prepared(index, LaneEntry::Ref(GcSlot::NULL)) };
        }
        lane.ring_head = Some(new_head);
        lane.len = len;
        **revision = next;
        Ok(Some(value))
    }

    pub(crate) fn ring_clear(&mut self, lane: usize) -> Result<(), LaneError> {
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        let lane = lanes.get_mut(lane).ok_or(GcError::InvalidIndex)?;
        lane.ring_head.ok_or(LaneError::InvalidValue)?;
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        // Neither tracing nor growth reads anything outside the live runs.
        lane.ring_head = Some(0);
        lane.len = 0;
        **revision = next;
        Ok(())
    }
}

impl GcHeap {
    /// Exact additional bytes at peak, while the old backing block is still charged.
    ///
    /// # Safety
    /// The owner and scoped input must satisfy `read_lane_native` requirements.
    pub(crate) unsafe fn ring_edit_bytes<T: NativeData>(
        &self,
        at: &RingLane<'_>,
        edit: RingEdit,
    ) -> Result<usize, LaneError> {
        // SAFETY: the caller holds the live owner and its scoped input.
        let payload = unsafe {
            self.checked_native_slot::<LanePayload<T>>(at.owner, at.tag, true)?
                .as_ref()
        };
        check_access(&payload.guard, at.guard, true)?;
        ring_lane(payload, at)?;
        let lane = &payload.lanes.entries()[at.index];
        let plan = RingPlan::prepare(lane, edit, payload.revision, &self.scoped)?;
        Ok(plan.growth.map_or(0, |layout| layout.size()))
    }

    /// Recheck admission after any safepoint. No state changes until staging succeeds.
    ///
    /// # Safety
    /// The owner and scoped input must satisfy `read_lane_native` requirements.
    /// `check` may only poll cancellation and must not reenter the heap.
    pub(crate) unsafe fn edit_ring<T: NativeData>(
        &mut self,
        at: &RingLane<'_>,
        edit: RingEdit,
        mut check: impl FnMut() -> Result<(), LaneError>,
    ) -> Result<(), LaneError> {
        check()?;
        // SAFETY: the caller holds the live owner and its scoped input.
        let payload =
            unsafe { self.checked_native_slot::<LanePayload<T>>(at.owner, at.tag, true)? }.as_ptr();
        // SAFETY: guard access is shared, and all other loans are disjoint fields.
        unsafe {
            check_access(&(*payload).guard, at.guard, true)?;
            ring_lane(&*payload, at)?;
            let lane = &mut (*payload).lanes.entries_mut()[at.index];
            let revision = &mut (*payload).revision;
            let plan = RingPlan::prepare(lane, edit, *revision, &self.scoped)?;
            let (staged, bytes) =
                if let Some(layout) = plan.growth.filter(|layout| layout.size() != 0) {
                    let peak = self.admit_bytes(layout.size())?;
                    let mut next = Block::new(layout)?;
                    copy_live(lane, &mut next, &mut check)?;
                    check()?;
                    (Some(next), peak - lane.bytes())
                } else {
                    (None, self.live_bytes)
                };
            plan.commit(lane, revision, staged);
            self.live_bytes = bytes;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
