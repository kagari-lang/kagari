#[cfg(test)]
use std::mem;

use super::{GcError, GcHeap, GcSlot, storage::RepeatBuilder};

// One flat tail of this many 64-bit elements plus its header fits a page slot.
const SMALL_REPEAT: usize = 63;
const REPEAT_CHUNK: usize = 512;

#[derive(Clone, Copy)]
pub(in crate::kernel) enum RepeatValue {
    Ref(GcSlot),
    Scalar(u64),
}

impl GcHeap {
    /// Fill typed storage without registering a partially initialized object.
    /// `poll` may collect or abort; it must not reenter or change the roots.
    ///
    /// # Safety
    /// A reference input must satisfy `alloc`'s edge contract and remain
    /// rooted on every poll. Keep the result rooted after successful return.
    pub(in crate::kernel) unsafe fn repeat_array<E: From<GcError>>(
        &mut self,
        value: RepeatValue,
        count: u32,
        mut poll: impl FnMut(&mut Self) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let count = usize::try_from(count).map_err(|_| GcError::LayoutOverflow)?;
        poll(self)?;
        if count <= SMALL_REPEAT {
            return Ok(match value {
                RepeatValue::Ref(slot) => {
                    // SAFETY: the input is rooted and allocation cannot collect.
                    unsafe { self.alloc(0, &[slot; SMALL_REPEAT][..count], &[]) }?
                }
                RepeatValue::Scalar(bits) => self.alloc_leaf(0, &[bits; SMALL_REPEAT][..count])?,
            });
        }

        #[cfg(test)]
        if mem::take(&mut self.fail_object_allocation) {
            return Err(GcError::AllocationFailure.into());
        }
        let mut pending = RepeatBuilder::new(value, count)?;
        for start in (0..count).step_by(REPEAT_CHUNK) {
            pending.append((count - start).min(REPEAT_CHUNK));
            poll(self)?;
        }
        Ok(self.publish_individual(pending.finish())?)
    }
}
