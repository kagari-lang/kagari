//! Bounded dense row edits with ordered writes to separate u32 index lanes.

use crate::heap::GcError;

use super::{LaneAccess, LaneEntry, LaneError, LaneKind, LaneValue, LaneViews};

type IndexUpdate = Option<(usize, usize, u32)>;

impl LaneViews<'_> {
    pub(crate) fn push_indexed_row<const N: usize>(
        &mut self,
        fields: [(usize, LaneValue); N],
        updates: &[IndexUpdate],
    ) -> Result<(), LaneError> {
        self.check_index_updates(&fields.map(|(lane, _)| lane), updates)?;
        self.push_row(fields)?;
        self.apply_index_updates(updates);
        Ok(())
    }

    pub(crate) fn swap_remove_indexed_row(
        &mut self,
        fields: &[usize],
        row: usize,
        updates: &[IndexUpdate],
    ) -> Result<(), LaneError> {
        self.check_index_updates(fields, updates)?;
        let first = *fields.first().ok_or(GcError::InvalidIndex)?;
        let len = self.len(first)?;
        if row >= len {
            return Err(GcError::InvalidIndex.into());
        }
        for (i, &field) in fields.iter().enumerate() {
            if fields[..i].contains(&field) || self.len(field)? != len {
                return Err(GcError::InvalidIndex.into());
            }
        }
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        let last = len - 1;
        for &field in fields {
            let lane = &mut lanes[field];
            // Every selected lane still has the same initialized prefix.
            lane.swap(row, last).expect("validated dense row");
            lane.len = last;
        }
        **revision = next;
        self.apply_index_updates(updates);
        Ok(())
    }

    pub(crate) fn clear_rows(&mut self) -> Result<(), LaneError> {
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        for lane in lanes.iter() {
            lane.check_prefix()?;
        }
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        for lane in lanes.iter_mut() {
            lane.len = 0;
        }
        **revision = next;
        Ok(())
    }

    fn check_index_updates(
        &self,
        fields: &[usize],
        updates: &[IndexUpdate],
    ) -> Result<(), LaneError> {
        for &(index, slot, _) in updates.iter().flatten() {
            let lane = self.lane(index)?;
            if lane.kind != LaneKind::U32 || fields.contains(&index) {
                return Err(LaneError::InvalidValue);
            }
            if slot >= lane.len {
                return Err(GcError::InvalidIndex.into());
            }
        }
        Ok(())
    }

    fn apply_index_updates(&mut self, updates: &[IndexUpdate]) {
        let LaneAccess::Write(lanes, _) = &mut self.access else {
            unreachable!("successful row edit holds an exclusive loan");
        };
        for &(index, slot, value) in updates.iter().flatten() {
            // SAFETY: this loan checked every slot in a u32 prefix disjoint
            // from the edited lanes. Repeated writes apply in caller order.
            unsafe { lanes[index].write_prepared(slot, LaneEntry::Scalar(u64::from(value))) };
        }
    }
}
