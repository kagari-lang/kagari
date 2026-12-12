//! Same-lane edits that commit only after a cancellable, reversible shift.

use std::{mem, ops::Range, ptr};

use kagari_base::cancellation::CancellationToken;

use crate::heap::{GcError, GcSlot};

use super::{Lane, LaneAccess, LaneEntry, LaneError, LaneKind, LaneValue, LaneViews, check_cancel};

const SHIFT_CHUNK_BYTES: usize = 4096;

#[derive(Clone, Copy)]
enum Shift {
    Right,
    Left,
}

struct ShiftPoll<'a> {
    cancel: &'a CancellationToken,
    #[cfg(test)]
    checks_before_cancel: Option<usize>,
}

impl<'a> ShiftPoll<'a> {
    fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            #[cfg(test)]
            checks_before_cancel: None,
        }
    }

    fn check(&mut self) -> Result<(), LaneError> {
        #[cfg(test)]
        if let Some(checks) = &mut self.checks_before_cancel {
            *checks = checks.checked_sub(1).ok_or(LaneError::Cancelled)?;
        }
        check_cancel(self.cancel)
    }
}

impl LaneViews<'_> {
    pub(crate) fn swap_structural(
        &mut self,
        lane: usize,
        a: usize,
        b: usize,
    ) -> Result<(), LaneError> {
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        let lane = lanes.get_mut(lane).ok_or(GcError::InvalidIndex)?;
        lane.check_prefix()?;
        if a >= lane.len || b >= lane.len {
            return Err(GcError::InvalidIndex.into());
        }
        if a != b {
            let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
            lane.swap(a, b)?;
            **revision = next;
        }
        Ok(())
    }

    pub(crate) fn insert(
        &mut self,
        lane: usize,
        element: usize,
        value: LaneValue,
        cancel: &CancellationToken,
    ) -> Result<(), LaneError> {
        self.insert_checked(lane, element, value, ShiftPoll::new(cancel))
    }

    fn insert_checked(
        &mut self,
        lane: usize,
        element: usize,
        value: LaneValue,
        poll: ShiftPoll<'_>,
    ) -> Result<(), LaneError> {
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        let lane = lanes.get_mut(lane).ok_or(GcError::InvalidIndex)?;
        lane.check_prefix()?;
        if element > lane.len {
            return Err(GcError::InvalidIndex.into());
        }
        let entry = lane.prepare_push(value, self.scoped)?;
        if matches!(entry, LaneEntry::Ref(slot) if slot.is_null()) {
            return Err(GcError::InvalidSlot.into());
        }
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        // SAFETY: the source is initialized and there is a spare tail slot.
        unsafe { lane.shift(element..lane.len, Shift::Right, poll) }?;
        // SAFETY: the entry was validated for this lane and the index is in capacity.
        unsafe { lane.write_prepared(element, entry) };
        lane.len += 1;
        **revision = next;
        Ok(())
    }

    pub(crate) fn remove(
        &mut self,
        lane: usize,
        element: usize,
        out: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<Option<LaneValue>, LaneError> {
        self.remove_checked(lane, element, out, ShiftPoll::new(cancel))
    }

    fn remove_checked(
        &mut self,
        lane: usize,
        element: usize,
        out: Option<usize>,
        poll: ShiftPoll<'_>,
    ) -> Result<Option<LaneValue>, LaneError> {
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        let lane = lanes.get_mut(lane).ok_or(GcError::InvalidIndex)?;
        lane.check_prefix()?;
        if element >= lane.len {
            return Ok(None);
        }
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        let (removed, value, destination) = match lane.kind {
            LaneKind::Unit => (LaneEntry::Unit, LaneValue::Unit, None),
            LaneKind::Ref => {
                let removed = lane.refs()[element];
                if removed.is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                let out = out.ok_or(LaneError::InvalidValue)?;
                let slot = self.scoped.get_mut(out).ok_or(GcError::InvalidIndex)?;
                let previous = mem::replace(slot, removed);
                (
                    LaneEntry::Ref(removed),
                    LaneValue::Ref(out),
                    Some((slot, previous)),
                )
            }
            _ => {
                let bits = lane.scalar(element);
                (LaneEntry::Scalar(bits), LaneValue::Scalar(bits), None)
            }
        };
        // SAFETY: the source is initialized and shifting left overwrites only
        // the already-saved entry and the prefix of that source.
        if let Err(error) = unsafe { lane.shift(element + 1..lane.len, Shift::Left, poll) } {
            // SAFETY: the inverse shift restored the source. Restore the entry
            // just before that source from its saved value before ending the loan.
            unsafe { lane.write_prepared(element, removed) };
            if let Some((slot, previous)) = destination {
                *slot = previous;
            }
            return Err(error);
        }
        // The trailing copy is outside the initialized/traced prefix now.
        lane.len -= 1;
        **revision = next;
        Ok(Some(value))
    }
}

impl Lane {
    /// # Safety
    /// `source` is within the initialized prefix and the shifted range is
    /// in capacity. The caller must save any entry overwritten outside the
    /// source and restore it on error. No GC/reentry may occur before commit
    /// or rollback.
    unsafe fn shift(
        &mut self,
        source: Range<usize>,
        direction: Shift,
        mut poll: ShiftPoll<'_>,
    ) -> Result<(), LaneError> {
        poll.check()?;
        if source.is_empty() || self.kind == LaneKind::Unit {
            return Ok(());
        }
        let chunk_len = SHIFT_CHUNK_BYTES / self.kind.width();
        let mut moved = 0;
        while moved < source.len() {
            let count = (source.len() - moved).min(chunk_len);
            let (from, to) = match direction {
                Shift::Right => {
                    let from = source.end - moved - count;
                    (from, from + 1)
                }
                Shift::Left => {
                    let from = source.start + moved;
                    (from, from - 1)
                }
            };
            // SAFETY: right shifts consume the suffix backwards, left shifts
            // consume the prefix forwards. Uncopied source entries stay intact.
            unsafe { self.copy_within(from, to, count) };
            moved += count;
            if let Err(error) = poll.check() {
                let (restore_from, restore_to) = match direction {
                    Shift::Right => (source.end - moved + 1, source.end - moved),
                    Shift::Left => (source.start - 1, source.start),
                };
                // SAFETY: the copied interval still holds every moved entry.
                // Recovery must finish even though cancellation is already set.
                unsafe { self.copy_within(restore_from, restore_to, moved) };
                return Err(error);
            }
        }
        Ok(())
    }

    /// # Safety
    /// The source and destination ranges are in capacity, and the source
    /// entries are initialized, including any shifted entries beyond `len`.
    unsafe fn copy_within(&mut self, from: usize, to: usize, count: usize) {
        let base = self
            .block
            .as_ref()
            .expect("nonzero-width shift has storage")
            .base();
        // SAFETY: both ranges are in this allocation and `copy` allows overlap.
        // Copy reference entries as slots to preserve their pointer provenance.
        unsafe {
            if self.kind == LaneKind::Ref {
                let base = base.cast::<GcSlot>();
                ptr::copy(base.add(from), base.add(to), count);
            } else {
                let width = self.kind.width();
                ptr::copy(base.add(from * width), base.add(to * width), count * width);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::heap::{
        GcHeap,
        storage::native::lanes::{
            LaneLayout,
            resize::{NO_REBUILD, ResizeTarget::Preserve},
        },
    };

    use super::*;

    const TAG: u16 = 17;

    #[test]
    fn structural_edits_restore_ref_lane_after_multiple_copied_chunks() {
        let mut heap = GcHeap::new();
        let cancel = CancellationToken::default();
        let owner = heap
            .alloc_lane_native(TAG, (), &[LaneLayout::Prefix(LaneKind::Ref)])
            .unwrap();
        let elements = [11, 22, 33, 44, 55].map(|bits| heap.alloc_leaf(0, &[bits]).unwrap());
        let roots = heap.scoped_reserve(elements.len() + 1).unwrap();
        let out = roots + elements.len();
        let len = 2 * (SHIFT_CHUNK_BYTES / size_of::<GcSlot>()) + 17;
        let position = 7;
        let original: Vec<_> = (0..len).map(|i| elements[i % elements.len()]).collect();
        let after_two_chunks = || ShiftPoll {
            cancel: &cancel,
            checks_before_cancel: Some(2),
        };
        // SAFETY: no safepoint occurs with the freshly allocated owner or values unrooted.
        unsafe {
            for (index, value) in elements.into_iter().enumerate() {
                heap.scoped_set(roots + index, value);
            }
            heap.scoped_set(out, elements[0]);
            heap.resize_lane_targets::<(), _>(
                owner,
                TAG,
                None,
                &[Preserve(len + 1)],
                &cancel,
                NO_REBUILD,
            )
            .unwrap();
            let bytes = heap.live_bytes();
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                for i in 0..len {
                    lanes
                        .push(0, LaneValue::Ref(roots + i % elements.len()))
                        .unwrap();
                }
                lanes.mark_structural().unwrap();
                assert_eq!(
                    lanes.insert_checked(0, position, LaneValue::Ref(roots), after_two_chunks()),
                    Err(LaneError::Cancelled)
                );
                assert_eq!(lanes.lane(0).unwrap().refs(), original);
                assert_eq!(
                    lanes.remove_checked(0, position, Some(out), after_two_chunks()),
                    Err(LaneError::Cancelled)
                );
                assert_eq!(lanes.lane(0).unwrap().refs(), original);
                assert_eq!(
                    (lanes.len(0), lanes.capacity(0), lanes.revision()),
                    (Ok(len), Ok(len + 1), 1)
                );
            })
            .unwrap();
            assert_eq!(heap.live_bytes(), bytes);
        }
        assert_eq!(heap.scoped_slot(out), elements[0]);
    }

    #[test]
    fn structural_edits_check_capacity_bounds_and_revision_at_the_packed_lane() {
        let cancel = CancellationToken::default();
        let mut heap = GcHeap::new();
        let owner = heap
            .alloc_lane_native(TAG, (), &[LaneLayout::Prefix(LaneKind::I16)])
            .unwrap();
        let invalid = Err(LaneError::Heap(GcError::InvalidIndex));
        let values = [-12_i16, -7, 42].map(|n| LaneValue::Scalar(n as u64));
        // SAFETY: the freshly allocated owner is still live; these operations cannot collect.
        unsafe {
            heap.resize_lane_targets::<(), _>(
                owner,
                TAG,
                None,
                &[Preserve(3)],
                &cancel,
                NO_REBUILD,
            )
            .unwrap();
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                lanes.push(0, values[0]).unwrap();
                lanes.push(0, values[2]).unwrap();
                assert_eq!(lanes.insert(0, 3, values[1], &cancel), invalid);
                assert_eq!(
                    lanes.insert(0, 1, LaneValue::Scalar(0xffff), &cancel),
                    Err(LaneError::InvalidValue)
                );
                assert_eq!(lanes.revision(), 0);
                assert_eq!(lanes.insert(0, 1, values[1], &cancel), Ok(()));
                assert_eq!(lanes.insert(0, 3, values[1], &cancel), invalid);
                assert_eq!(lanes.remove(0, 1, None, &cancel), Ok(Some(values[1])));
                assert_eq!(lanes.get(0, 1, None), Ok(values[2]));
                assert_eq!(lanes.revision(), 2);

                let LaneAccess::Write(_, revision) = &mut lanes.access else {
                    panic!("expected an edit loan");
                };
                **revision = u64::MAX;
                assert_eq!(
                    lanes.insert(0, 0, values[1], &cancel),
                    Err(LaneError::RevisionOverflow)
                );
                assert_eq!(
                    lanes.remove(0, 0, None, &cancel),
                    Err(LaneError::RevisionOverflow)
                );
                assert_eq!(lanes.remove(0, 2, None, &cancel), Ok(None));
                assert_eq!(
                    lanes.swap_structural(0, 0, 1),
                    Err(LaneError::RevisionOverflow)
                );
                assert_eq!(lanes.swap_structural(0, 1, 1), Ok(()));
                assert_eq!(lanes.swap_structural(0, 2, 2), invalid);
                assert_eq!((lanes.len(0), lanes.revision()), (Ok(2), u64::MAX));
                assert_eq!(lanes.get(0, 0, None), Ok(values[0]));
                assert_eq!(lanes.get(0, 1, None), Ok(values[2]));
            })
            .unwrap();
        }
    }
}
