#[cfg(test)]
use std::mem;

use super::{
    GcError, GcHeap, GcSlot,
    page::SLOT_SIZES,
    storage::{RepeatBuilder, SINGLE_REFS, SINGLE_SCALARS},
};

const MAX_SLOT: usize = SLOT_SIZES[SLOT_SIZES.len() - 1];
const SMALL_REFS: usize = (MAX_SLOT - SINGLE_REFS) / size_of::<GcSlot>();
const SMALL_SCALARS: usize = (MAX_SLOT - SINGLE_SCALARS) / size_of::<u64>();
const REPEAT_CHUNK: usize = 512;

#[derive(Clone, Copy)]
pub(crate) enum RepeatValue {
    Ref(GcSlot),
    Scalar(u64),
}

impl GcHeap {
    /// Fill typed storage without registering a partially initialized object.
    /// `poll` admits the allocation and may collect; it must not reenter or
    /// change the roots. `check_cancel` runs during filling and must not collect.
    ///
    /// # Safety
    /// A reference input must satisfy `alloc`'s edge contract and remain
    /// rooted on every poll. Keep the result rooted after successful return.
    pub(crate) unsafe fn repeat_array<E: From<GcError>>(
        &mut self,
        value: RepeatValue,
        count: u32,
        mut poll: impl FnMut(&mut Self, usize) -> Result<(), E>,
        mut check_cancel: impl FnMut() -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let count = usize::try_from(count).map_err(|_| GcError::LayoutOverflow)?;
        match value {
            RepeatValue::Ref(slot) if count <= SMALL_REFS => {
                poll(self, self.upcoming_tail_bytes(count, 0)?)?;
                // SAFETY: the input is rooted and allocation cannot collect.
                return Ok(unsafe { self.alloc(0, &[slot; SMALL_REFS][..count], &[]) }?);
            }
            RepeatValue::Scalar(bits) if count <= SMALL_SCALARS => {
                poll(self, self.upcoming_tail_bytes(0, count)?)?;
                return Ok(self.alloc_leaf(0, &[bits; SMALL_SCALARS][..count])?);
            }
            _ => {}
        }

        let mut pending = RepeatBuilder::new(value, count, |upcoming_bytes| -> Result<(), E> {
            poll(self, upcoming_bytes)?;
            #[cfg(test)]
            if mem::take(&mut self.fail_object_allocation) {
                return Err(GcError::AllocationFailure.into());
            }
            Ok(())
        })?;
        for start in (0..count).step_by(REPEAT_CHUNK) {
            pending.append((count - start).min(REPEAT_CHUNK));
            check_cancel()?;
        }
        Ok(self.publish_individual(pending.finish())?)
    }
}
