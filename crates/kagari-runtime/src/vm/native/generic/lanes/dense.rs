//! One loan per dense row operation, including its bounded index updates.

use crate::{
    native::{binding::NativeFault, payload::NativeData},
    vm::native::generic::{GenericCtx, GenericValue},
};

use super::BoundStorage;

impl<'scope> GenericCtx<'scope, '_> {
    /// Append a row and update initialized u32 index slots under one loan.
    /// Each present update is (lane, slot, value). Updates apply in order and
    /// must be disjoint from the row lanes. Errors leave the revision and all
    /// lanes unchanged. This operation never grows storage.
    pub fn push_indexed_row<T: NativeData, const N: usize, const M: usize>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        fields: [(usize, &GenericValue<'_>); N],
        updates: &[Option<(usize, usize, u32)>; M],
    ) -> Result<(), NativeFault> {
        let owner = self.owner(owner)?;
        let inputs = self.check_row_inputs(owner, fields)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| {
            views.push_indexed_row(inputs, updates)
        })
    }

    /// Replace the selected row by the last one and truncate all distinct
    /// field lanes. The same ordered u32 updates as in `push_indexed_row`
    /// commit with the row and a single revision advance, or nothing changes.
    pub fn swap_remove_indexed_row<T: NativeData, const N: usize, const M: usize>(
        &mut self,
        owner: &BoundStorage<'_, T>,
        fields: &[usize; N],
        row: usize,
        updates: &[Option<(usize, usize, u32)>; M],
    ) -> Result<(), NativeFault> {
        let owner = self.owner(owner)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| {
            views.swap_remove_indexed_row(fields, row, updates)
        })
    }

    /// Clear all prefix lanes and advance the logical revision once. An
    /// owner with a ring lane is rejected before any storage is changed.
    pub fn clear_rows<T: NativeData>(
        &mut self,
        owner: &BoundStorage<'_, T>,
    ) -> Result<(), NativeFault> {
        let owner = self.owner(owner)?;
        self.edit_lanes::<T, _>(owner, |_, mut views| views.clear_rows())
    }
}
