//! Access to exact fixed arrays rooted in the outgoing Native window.

use kagari_exec::abi::representation::SlotBank;

use crate::{
    heap::GcError,
    native::{
        array::{ArrayOperation, PreparedArray},
        binding::{NativeArray, NativeFault, NativeOutput, NativeRef, NativeValue},
    },
    scalar::Scalar,
    vm::{
        Fault,
        arrays::{array_fault, tail_index},
    },
};

use super::NativeCtx;

impl<'call> NativeCtx<'call, '_> {
    /// Read the length of an exact scalar array lent to this call.
    pub fn array_len<T: Scalar>(
        &self,
        array: &NativeRef<'call, NativeArray<T>>,
    ) -> Result<usize, NativeFault> {
        Ok(self.array_length_at(array.index())? as usize)
    }

    pub(crate) fn array_length_at(&self, index: usize) -> Result<u64, NativeFault> {
        let slot = self.execution.scratch.refs[index];
        // SAFETY: linking checked the receiver. The outgoing slot remains live.
        Ok(unsafe { self.execution.heap.array_len(slot) }? as u64)
    }

    /// Read one exact scalar without coercion or a heap borrow escaping the call.
    /// An index outside the array returns `None`.
    pub fn array_element<T: Scalar>(
        &self,
        array: &NativeRef<'call, NativeArray<T>>,
        index: usize,
    ) -> Result<Option<T>, NativeFault> {
        let slot = self.execution.scratch.refs[array.index()];
        // SAFETY: the rooted argument has the exact linked element type T.
        match unsafe { self.execution.heap.array_scalar(slot, index) } {
            Ok(bits) => T::decode(bits).map(Some).ok_or(NativeFault::InvalidScalar),
            Err(GcError::InvalidIndex) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn scalar_array_index(&self, [refs, scalars]: [usize; 2]) -> Result<u64, Fault> {
        let array = self.execution.scratch.refs[refs];
        let index = tail_index(self.execution.scratch.scalars[scalars])?;
        // SAFETY: the installed adapter proved the carrier and the argument
        // is still rooted in the live outgoing slot.
        unsafe { self.execution.heap.array_scalar(array, index) }.map_err(array_fault)
    }

    pub(super) fn array_operation(
        self,
        prepared: PreparedArray,
        [refs, scalars]: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        let value = match prepared.operation {
            ArrayOperation::Length => NativeValue::Scalar(self.array_length_at(refs)?),
            ArrayOperation::Index if prepared.bank == SlotBank::Scalar => {
                NativeValue::Scalar(self.scalar_array_index([refs, scalars])?)
            }
            ArrayOperation::Index => {
                let array = self.execution.scratch.refs[refs];
                let index = tail_index(self.execution.scratch.scalars[scalars])?;
                let heap = &mut self.execution.heap;
                // SAFETY: the exact reference array is rooted through registration.
                let element = unsafe { heap.array_ref(array, index) }.map_err(array_fault)?;
                // SAFETY: the array keeps the edge live until root registration.
                NativeValue::Ref(unsafe { heap.root(element) }?)
            }
        };
        Ok(NativeOutput::Value(value))
    }
}
