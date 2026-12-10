//! Single-row reads of exact, rooted array carriers.

use kagari_bytecode::program::SlotBank;

use crate::{
    heap::{GcSlot, storage::native::lanes::LaneValue},
    native::{binding::NativeFault, generic::PreparedValue},
    vm::{Fault, Returned, aggregate::read_tail_element},
};

use super::{GenericCtx, GenericValue, PendingRoot, capture, is_unit, type_mismatch};

impl<'scope> GenericCtx<'scope, '_> {
    /// Read the fixed length of an exact array in this scope or an active ancestor.
    /// A non-array or an array without a supported element carrier is rejected.
    pub fn array_len(&self, array: &GenericValue<'_>) -> Result<usize, NativeFault> {
        let (slot, element) = self.array(array)?;
        let heap = &self.execution.heap;
        // SAFETY: the array's scoped root is live and its linked type gives the
        // element bank. This shared borrow cannot collect or reenter the VM.
        Ok(unsafe {
            match SlotBank::for_value(&element.ty) {
                SlotBank::Ref => heap.refs(slot)?.len(),
                SlotBank::Scalar => heap.scalars(slot)?.len(),
            }
        })
    }

    /// Read the current element at a zero-based index, with no coercion.
    /// Out-of-bounds indices and invalid scalar encodings fail. A reference
    /// stays rooted in this scope even if a later callback replaces the row.
    /// Use `with_temp_scope` per iteration to release those roots promptly.
    pub fn array_get(
        &mut self,
        array: &GenericValue<'_>,
        index: usize,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let (slot, element) = self.array(array)?;
        let bank = SlotBank::for_value(&element.ty);
        // SAFETY: the array is rooted and the bank comes from its exact linked
        // element type. Only a copy of one element survives the heap borrow.
        let value = unsafe { read_tail_element(self.execution.heap, slot, bank, index) }?
            .ok_or(Fault::ArrayIndexOutOfBounds)?;
        let value = match value {
            Returned::Scalar(0) if is_unit(&element.ty) => Returned::Unit,
            value => value,
        };
        let mut root = PendingRoot::new(self.execution, bank == SlotBank::Ref)?;
        let data = capture(&mut root, element, value)?;
        drop(root);
        Ok(self.mint(data))
    }

    fn array(
        &self,
        value: &GenericValue<'_>,
    ) -> Result<(GcSlot, &'scope PreparedValue), NativeFault> {
        let LaneValue::Ref(index) = self.carrier(value)? else {
            return Err(type_mismatch());
        };
        let element = self
            .prepared
            .arrays
            .get(&value.data.token)
            .ok_or_else(type_mismatch)?;
        Ok((self.execution.heap.scoped_slot(index), element))
    }
}
