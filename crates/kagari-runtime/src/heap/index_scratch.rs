//! Exact-layout, non-traced index buffers for synchronous Native scopes.

use std::{alloc::Layout, cell::Cell, mem::size_of, slice};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;

use super::{GcError, GcHeap, storage::Block};

pub(crate) struct IndexScratchLayout(Layout);

impl IndexScratchLayout {
    pub(crate) fn new(len: usize) -> Result<Self, GcError> {
        Layout::array::<Cell<usize>>(len)
            .map(Self)
            .map_err(|_| GcError::LayoutOverflow)
    }

    pub(crate) fn bytes(&self) -> usize {
        self.0.size()
    }
}

/// An initialized block charged to the allocating heap. Its synchronous scope
/// must return it to that same heap via `release_index_scratch` on every exit.
#[must_use]
pub(crate) struct IndexScratch(Option<Block>);

impl IndexScratch {
    pub(crate) fn cells(&self) -> &[Cell<usize>] {
        let Some(block) = &self.0 else {
            return &[];
        };
        // SAFETY: allocation and initialization use the exact Cell layout;
        // the result cannot outlive the owned block.
        unsafe {
            slice::from_raw_parts(block.base().cast(), block.size() / size_of::<Cell<usize>>())
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IndexScratchError {
    Heap(GcError),
    Cancelled,
}

impl From<GcError> for IndexScratchError {
    fn from(error: GcError) -> Self {
        Self::Heap(error)
    }
}

impl GcHeap {
    /// The caller may poll GC before this operation. From reservation through
    /// initialization there are only cancellation checks and no safepoints.
    pub(crate) fn alloc_index_scratch(
        &mut self,
        layout: IndexScratchLayout,
        cancel: &CancellationToken,
    ) -> Result<IndexScratch, IndexScratchError> {
        self.alloc_index_scratch_with(layout, cancel, Block::new)
    }

    fn alloc_index_scratch_with(
        &mut self,
        layout: IndexScratchLayout,
        cancel: &CancellationToken,
        allocate: impl FnOnce(Layout) -> Result<Block, GcError>,
    ) -> Result<IndexScratch, IndexScratchError> {
        let check_cancel = || {
            if EXECUTION_CANCELLATION && cancel.check().is_err() {
                Err(IndexScratchError::Cancelled)
            } else {
                Ok(())
            }
        };
        check_cancel()?;
        self.check_quarantine()?;
        let bytes = layout.bytes();
        if bytes == 0 {
            return Ok(IndexScratch(None));
        }
        let pending = self.charge_scoped_scratch(bytes)?;
        let block = allocate(layout.0)?;
        let cells = block.base().cast::<Cell<usize>>();
        assert!(block.size() == bytes && cells.is_aligned());
        let len = bytes / size_of::<Cell<usize>>();
        const INIT_CHUNK: usize = 512;
        for start in (0..len).step_by(INIT_CHUNK) {
            check_cancel()?;
            let count = (len - start).min(INIT_CHUNK);
            // SAFETY: this chunk is in the exact Cell allocation and not lent.
            // Cell<usize> has usize's layout and zero initializes a valid value.
            unsafe { cells.add(start).write_bytes(0, count) };
        }
        check_cancel()?;
        pending.keep();
        Ok(IndexScratch(Some(block)))
    }

    pub(crate) fn release_index_scratch(&mut self, scratch: IndexScratch) {
        let bytes = scratch.0.as_ref().map_or(0, Block::size);
        drop(scratch);
        self.refund_scoped_scratch(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_scratch_admits_before_allocation_and_refunds_failed_staging() {
        let cancel = CancellationToken::default();
        let layout = || IndexScratchLayout::new(1024).unwrap();
        let budget = layout().bytes();
        let mut heap = GcHeap::with_limit(budget);
        let empty = heap
            .alloc_index_scratch_with(IndexScratchLayout::new(0).unwrap(), &cancel, |_| {
                panic!("zero-length scratch must not allocate")
            })
            .unwrap();
        assert!(empty.cells().is_empty());
        heap.release_index_scratch(empty);
        assert_eq!(heap.live_bytes(), 0);

        let active = heap
            .alloc_index_scratch(IndexScratchLayout::new(1).unwrap(), &cancel)
            .unwrap();
        let baseline = heap.live_bytes();
        let blocked = heap.alloc_index_scratch_with(layout(), &cancel, |_| {
            panic!("allocator called past the combined quota")
        });
        assert!(matches!(
            blocked,
            Err(IndexScratchError::Heap(GcError::LimitExceeded))
        ));
        assert_eq!(heap.live_bytes(), baseline);
        heap.release_index_scratch(active);

        let failed =
            heap.alloc_index_scratch_with(layout(), &cancel, |_| Err(GcError::AllocationFailure));
        assert!(matches!(
            failed,
            Err(IndexScratchError::Heap(GcError::AllocationFailure))
        ));
        assert_eq!(heap.live_bytes(), 0);
        let result = heap.alloc_index_scratch_with(layout(), &cancel, |layout| {
            let block = Block::new(layout)?;
            cancel.cancel();
            Ok(block)
        });
        if EXECUTION_CANCELLATION {
            assert!(matches!(result, Err(IndexScratchError::Cancelled)));
        } else {
            let scratch = result.unwrap();
            assert_eq!(scratch.cells().len(), 1024);
            assert!(scratch.cells().iter().all(|cell| cell.get() == 0));
            heap.release_index_scratch(scratch);
        }
        let mut allocated = false;
        let admission =
            heap.alloc_index_scratch_with(IndexScratchLayout::new(1).unwrap(), &cancel, |layout| {
                allocated = true;
                Block::new(layout)
            });
        assert_eq!(allocated, !EXECUTION_CANCELLATION);
        if EXECUTION_CANCELLATION {
            assert!(matches!(admission, Err(IndexScratchError::Cancelled)));
        } else {
            let scratch = admission.unwrap();
            assert_eq!(scratch.cells().len(), 1);
            assert_eq!(scratch.cells()[0].get(), 0);
            heap.release_index_scratch(scratch);
        }
        assert_eq!(heap.live_bytes(), 0);
        assert_eq!(heap.scoped_scratch_bytes, 0);
    }
}
