//! Non-traced index scratch charged for the full duration of a Native scope.

use std::cell::Cell;

use crate::{
    heap::{
        GcError,
        index_scratch::{IndexScratch, IndexScratchError, IndexScratchLayout},
    },
    native::binding::NativeFault,
    vm::{Execution, Fault},
};

use super::{GenericCtx, Scope, poll_allocation};

impl<'vm> GenericCtx<'_, 'vm> {
    /// Run in a temporary scope with `len` zero-initialized `usize` slots, charged
    /// against the actor's heap limit even across callbacks and collection. The
    /// buffer is released on success, error or unwind. Nested scratch scopes
    /// shadow this buffer; ordinary child scopes still access it. Use
    /// [`Self::check_cancel`] in long loops; individual reads/writes don't poll.
    pub fn with_index_scratch<R>(
        &mut self,
        len: usize,
        run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        self.execution.check_reentry_failure()?;
        let layout = IndexScratchLayout::new(len)?;
        // An empty scratch scope allocates no managed backing storage.
        if layout.bytes() != 0 {
            poll_allocation(self.execution, layout.bytes())?;
        }
        let mut identity = 0;
        let mut scope = Scope::new(&mut identity, Some(&self.scope), None);
        let scratch = ScratchScope::new(self.execution, layout)?;
        scope.indices = scratch.indices.as_ref().map(IndexScratch::cells);
        Self::run_temp_scope(
            scratch.execution,
            self.prepared,
            self.selected,
            self.bases,
            scope,
            run,
        )
    }

    /// Read one slot in the innermost active index scratch scope.
    pub fn index_scratch_get(&self, index: usize) -> Result<usize, NativeFault> {
        Ok(self.index_scratch_slot(index)?.get())
    }

    /// Set one slot in the innermost active index scratch scope.
    pub fn index_scratch_set(&mut self, index: usize, value: usize) -> Result<(), NativeFault> {
        self.index_scratch_slot(index)?.set(value);
        Ok(())
    }

    /// Borrow the active index table for a synchronous kernel. The loan ends
    /// before this context can collect, enter a nested scope or reenter Script.
    pub(crate) fn index_scratch_cells(&self) -> Result<&[Cell<usize>], NativeFault> {
        self.execution.check_reentry_failure()?;
        Ok(self
            .scope
            .ancestors()
            .find_map(|scope| scope.indices)
            .ok_or(GcError::InvalidIndex)?)
    }

    fn index_scratch_slot(&self, index: usize) -> Result<&Cell<usize>, NativeFault> {
        self.index_scratch_cells()?
            .get(index)
            .ok_or_else(|| GcError::InvalidIndex.into())
    }
}

struct ScratchScope<'run, 'vm> {
    execution: &'run mut Execution<'vm>,
    indices: Option<IndexScratch>,
}

impl<'run, 'vm> ScratchScope<'run, 'vm> {
    fn new(
        execution: &'run mut Execution<'vm>,
        layout: IndexScratchLayout,
    ) -> Result<Self, NativeFault> {
        let indices = execution
            .heap
            .alloc_index_scratch(layout, execution.cancel)
            .map_err(|error| match error {
                IndexScratchError::Heap(error) => NativeFault::from(error),
                IndexScratchError::Cancelled => NativeFault::from(Fault::Cancelled),
            })?;
        Ok(Self {
            execution,
            indices: Some(indices),
        })
    }
}

impl Drop for ScratchScope<'_, '_> {
    fn drop(&mut self) {
        if let Some(indices) = self.indices.take() {
            self.execution.heap.release_index_scratch(indices);
        }
    }
}
