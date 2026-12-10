//! Exact-layout UTF-8 scratch charged to the heap of its synchronous Native scope.

use std::{alloc::Layout, mem, ptr, slice, str};

use super::{
    GcError, GcHeap, GcSlot,
    storage::{Block, StringBuilder, StringWriter},
};

const COPY_CHUNK: usize = 4096;

/// Its scope must return it to the same heap on every exit.
#[derive(Default)]
pub(crate) struct StringScratch {
    block: Option<Block>,
    len: usize,
}

impl StringScratch {
    fn capacity(&self) -> usize {
        self.block.as_ref().map_or(0, Block::size)
    }

    pub(crate) fn growth_layout(&self, extra: usize) -> Result<Option<Layout>, GcError> {
        let max_capacity = (u32::MAX as usize).min(isize::MAX as usize);
        let needed = self
            .len
            .checked_add(extra)
            .filter(|&len| len <= max_capacity)
            .ok_or(GcError::LayoutOverflow)?;
        let capacity = self.capacity();
        if needed <= capacity {
            return Ok(None);
        }
        let grown = needed.max(capacity.saturating_mul(2).min(max_capacity));
        Ok(Some(
            Layout::array::<u8>(grown).map_err(|_| GcError::LayoutOverflow)?,
        ))
    }

    fn text(&self) -> &str {
        let Some(block) = &self.block else {
            return "";
        };
        // SAFETY: only complete UTF-8 appends advance len. The borrow prevents
        // changing or freeing this block while its initialized prefix is read.
        unsafe { str::from_utf8_unchecked(slice::from_raw_parts(block.base(), self.len)) }
    }

    pub(crate) fn append<E>(
        &mut self,
        text: &str,
        mut check_cancel: impl FnMut() -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(text.len() <= self.capacity() - self.len);
        if let Some(block) = &self.block {
            for (i, chunk) in text.as_bytes().chunks(COPY_CHUNK).enumerate() {
                check_cancel()?;
                let offset = self.len + i * COPY_CHUNK;
                // SAFETY: the destination tail fits the exclusively borrowed
                // block and cannot alias text. No references to uninitialized
                // bytes are formed, and a cancelled partial tail stays invisible.
                unsafe {
                    ptr::copy_nonoverlapping(chunk.as_ptr(), block.base().add(offset), chunk.len())
                };
            }
        }
        check_cancel()?;
        self.len += text.len();
        Ok(())
    }

    pub(crate) fn output_bytes(&self) -> Result<usize, GcError> {
        Ok(StringWriter::layout(self.len as u32)?.size())
    }
}

impl GcHeap {
    /// The caller polls first. Both layouts are charged during the copy, and
    /// failure leaves the original block and charge in place.
    pub(crate) fn grow_string_scratch<E: From<GcError>>(
        &mut self,
        scratch: &mut StringScratch,
        layout: Layout,
        mut check_cancel: impl FnMut() -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(layout.size() > scratch.capacity());
        check_cancel()?;
        let pending = self.charge_scoped_scratch(layout.size())?;
        let mut next = StringScratch {
            block: Some(Block::new(layout)?),
            len: 0,
        };
        next.append(scratch.text(), check_cancel)?;
        pending.keep();
        self.release_string_scratch(mem::replace(scratch, next));
        Ok(())
    }

    /// Publish a flat String while the entire scratch capacity is still charged.
    /// The caller polls first and roots the result before the next safepoint.
    pub(crate) fn finish_string_scratch<E: From<GcError>>(
        &mut self,
        scratch: &StringScratch,
        mut check_cancel: impl FnMut() -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        check_cancel()?;
        self.check_quarantine()?;
        self.check_allocation(scratch.output_bytes()?)?;
        let mut builder = StringBuilder::new(scratch.len as u32)?;
        let mut rest = scratch.text();
        while !rest.is_empty() {
            check_cancel()?;
            let end = rest.floor_char_boundary(rest.len().min(COPY_CHUNK));
            let (chunk, tail) = rest.split_at(end);
            builder.push(chunk);
            rest = tail;
        }
        check_cancel()?;
        Ok(self.finish_string(builder)?)
    }

    pub(crate) fn release_string_scratch(&mut self, scratch: StringScratch) {
        let bytes = scratch.capacity();
        drop(scratch);
        self.refund_scoped_scratch(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_scratch_charges_capacity_across_sweep_growth_and_output() {
        let text = "x".repeat(64);
        let initial = text.len();
        let output = StringWriter::layout(text.len() as u32).unwrap().size();
        let mut heap = GcHeap::with_limit(initial + output - 1);
        let mut scratch = StringScratch::default();
        let layout = scratch.growth_layout(initial).unwrap().unwrap();
        heap.grow_string_scratch::<GcError>(&mut scratch, layout, || Ok(()))
            .unwrap();
        scratch.append::<GcError>(&text, || Ok(())).unwrap();
        heap.alloc_leaf(0, &[]).unwrap();
        // SAFETY: there are no roots and the untraced scratch has no heap edges.
        unsafe { heap.collect(&[]) }.unwrap();
        assert_eq!(heap.live_bytes(), initial);
        let layout = scratch.growth_layout(initial).unwrap().unwrap();
        assert_eq!(layout.size(), 2 * initial);
        assert_eq!(
            heap.grow_string_scratch::<GcError>(&mut scratch, layout, || Ok(())),
            Err(GcError::LimitExceeded)
        );
        assert_eq!(
            heap.finish_string_scratch::<GcError>(&scratch, || Ok(())),
            Err(GcError::LimitExceeded)
        );
        assert_eq!(scratch.text(), text);
        assert_eq!(heap.live_bytes(), initial);
        heap.release_string_scratch(scratch);
        assert_eq!(heap.live_bytes(), 0);
    }

    #[test]
    fn string_scratch_cancels_partial_copies_without_publishing_tails() {
        #[derive(Debug, PartialEq, Eq)]
        enum CopyError {
            Heap(GcError),
            Cancelled,
        }

        impl From<GcError> for CopyError {
            fn from(error: GcError) -> Self {
                Self::Heap(error)
            }
        }

        fn stop_at(mut remaining: usize) -> impl FnMut() -> Result<(), CopyError> {
            move || {
                remaining -= 1;
                if remaining == 0 {
                    Err(CopyError::Cancelled)
                } else {
                    Ok(())
                }
            }
        }

        let text = "中".repeat(1500);
        let mut heap = GcHeap::new();
        let mut scratch = StringScratch::default();
        let layout = scratch.growth_layout(text.len()).unwrap().unwrap();
        heap.grow_string_scratch::<GcError>(&mut scratch, layout, || Ok(()))
            .unwrap();
        assert_eq!(scratch.append(&text, stop_at(2)), Err(CopyError::Cancelled));
        assert_eq!(scratch.text(), "");
        scratch.append::<GcError>(&text, || Ok(())).unwrap();
        let layout = scratch.growth_layout(1).unwrap().unwrap();
        assert_eq!(
            heap.grow_string_scratch(&mut scratch, layout, stop_at(3)),
            Err(CopyError::Cancelled)
        );
        assert_eq!(heap.live_bytes(), text.len());
        assert_eq!(scratch.text(), text);
        heap.grow_string_scratch::<GcError>(&mut scratch, layout, || Ok(()))
            .unwrap();
        scratch.append::<GcError>("!", || Ok(())).unwrap();
        let output = scratch.output_bytes().unwrap();
        assert_eq!(
            heap.finish_string_scratch(&scratch, stop_at(3)),
            Err(CopyError::Cancelled)
        );
        assert_eq!(heap.live_bytes(), layout.size());
        let slot = heap
            .finish_string_scratch::<GcError>(&scratch, || Ok(()))
            .unwrap();
        assert_eq!(heap.live_bytes(), layout.size() + output);
        heap.release_string_scratch(scratch);
        assert_eq!(heap.live_bytes(), output);
        // SAFETY: the fresh result is still live; no collection since publication.
        assert_eq!(unsafe { heap.string(slot) }.unwrap(), format!("{text}!"));
    }
}
