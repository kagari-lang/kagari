use core::cell::UnsafeCell;
use std::{mem, sync::Arc};

use super::{CallFrame, Fault, Limits};
use crate::kernel::{code::ProgramImage, heap::GcSlot};

#[derive(Default)]
pub(super) struct Scratch {
    pub(super) refs: Vec<GcSlot>,
    pub(super) scalars: Vec<u64>,
    pub(super) frames: Vec<CallFrame>,
    /// Exact older frame images, in admission order. The active image
    /// is index zero and does not occupy a slot here.
    pub(super) images: Vec<Arc<ProgramImage>>,
    #[cfg(test)]
    pub(super) fail_frame_growth: bool,
}

impl Scratch {
    pub(super) fn fits_entry(&self, bytes: usize, [refs, scalars]: [usize; 2]) -> bool {
        stack_bytes(
            self.refs.capacity().max(refs),
            self.scalars.capacity().max(scalars),
            self.frames.capacity().max(1),
            self.images.capacity(),
        )
        .is_ok_and(|committed| committed <= bytes)
    }

    pub(super) fn image_index(&self, retained: bool) -> Result<u32, Fault> {
        if retained {
            u32::try_from(self.images.len())
                .ok()
                .and_then(|index| index.checked_add(1))
                .ok_or(Fault::StackOverflow)
        } else {
            Ok(0)
        }
    }

    pub(super) fn reserve(
        &mut self,
        refs: usize,
        scalars: usize,
        retain_image: bool,
        limits: Limits,
    ) -> Result<(), Fault> {
        let frames = self
            .frames
            .len()
            .checked_add(1)
            .ok_or(Fault::StackOverflow)?;
        let images = self
            .images
            .len()
            .checked_add(usize::from(retain_image))
            .ok_or(Fault::StackOverflow)?;
        if frames > limits.frames || refs > u32::MAX as usize || scalars > u32::MAX as usize {
            return Err(Fault::StackOverflow);
        }
        // Check all minimum requirements before any allocation. Reserved spare
        // capacity in any bank still belongs to this execution.
        let required = stack_bytes(
            refs.max(self.refs.capacity()),
            scalars.max(self.scalars.capacity()),
            frames.max(self.frames.capacity()),
            images.max(self.images.capacity()),
        )?;
        let mut headroom = limits
            .bytes
            .checked_sub(required)
            .ok_or(Fault::StackOverflow)?;
        grow(&mut self.refs, refs, &mut headroom)?;
        grow(&mut self.scalars, scalars, &mut headroom)?;
        #[cfg(test)]
        if frames > self.frames.capacity() && mem::take(&mut self.fail_frame_growth) {
            return Err(Fault::AllocationFailure);
        }
        grow(&mut self.frames, frames, &mut headroom)?;
        grow(&mut self.images, images, &mut headroom)
    }

    pub(super) fn clear(&mut self) {
        self.refs.clear();
        self.scalars.clear();
        self.frames.clear();
        self.images.clear();
        #[cfg(test)]
        {
            self.fail_frame_growth = false;
        }
    }
}

fn stack_bytes(refs: usize, scalars: usize, frames: usize, images: usize) -> Result<usize, Fault> {
    let refs = footprint(refs, size_of::<GcSlot>())?;
    let scalars = footprint(scalars, size_of::<u64>())?;
    let frames = footprint(frames, size_of::<CallFrame>())?;
    let images = footprint(images, size_of::<Arc<ProgramImage>>())?;
    refs.checked_add(scalars)
        .and_then(|bytes| bytes.checked_add(frames))
        .and_then(|bytes| bytes.checked_add(images))
        .ok_or(Fault::StackOverflow)
}

fn footprint(count: usize, width: usize) -> Result<usize, Fault> {
    count.checked_mul(width).ok_or(Fault::StackOverflow)
}

fn grow<T>(storage: &mut Vec<T>, needed: usize, headroom: &mut usize) -> Result<(), Fault> {
    if needed <= storage.capacity() {
        return Ok(());
    }
    let width = size_of::<T>();
    let max = needed.saturating_add(*headroom / width);
    let target = needed.max(storage.capacity().saturating_mul(2)).min(max);
    let mut replacement = Vec::new();
    replacement
        .try_reserve_exact(target)
        .map_err(|_| Fault::AllocationFailure)?;
    let spare = footprint(replacement.capacity() - needed, width)?;
    *headroom = headroom.checked_sub(spare).ok_or(Fault::StackOverflow)?;
    replacement.append(storage);
    *storage = replacement;
    Ok(())
}

thread_local! {
    static POOL: UnsafeCell<Vec<Scratch>> = const { UnsafeCell::new(Vec::new()) };
}

pub(super) struct Loan(Scratch);

impl Loan {
    pub(super) fn take(bytes: usize, banks: [usize; 2]) -> Self {
        let scratch = POOL.with(|pool| {
            // SAFETY: thread-local, no references escape, and this block does
            // not allocate or invoke any user code.
            let pool = unsafe { &mut *pool.get() };
            let index = pool
                .iter()
                .rposition(|entry| entry.fits_entry(bytes, banks))?;
            Some(pool.swap_remove(index))
        });
        Self(scratch.unwrap_or_default())
    }

    pub(super) fn scratch(&mut self) -> &mut Scratch {
        &mut self.0
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        let mut scratch = mem::take(&mut self.0);
        scratch.clear();
        let _ = POOL.try_with(|pool| {
            // SAFETY: this access performs no allocation and calls no callbacks.
            let mut entries = unsafe { mem::take(&mut *pool.get()) };
            if entries.try_reserve(1).is_ok() {
                entries.push(scratch);
            }
            // SAFETY: any reentry during reservation has completed. Take its
            // cache rather than exposing a borrow across allocator calls.
            let reentrant = unsafe { mem::replace(&mut *pool.get(), entries) };
            drop(reentrant);
        });
    }
}
