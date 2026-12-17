//! Access to exact fixed arrays rooted in the outgoing Native window.

use kagari_exec::{heap::ArrayKind, layout::storage::ArrayStorage};
use std::sync::Arc;

use crate::{
    heap::{GcError, arrays::ArrayValue},
    native::{
        array::{ArrayOperation, PreparedArray},
        binding::{NativeArray, NativeFault, NativeOutput, NativeRef, NativeValue},
    },
    scalar::Scalar,
    vm::{
        Argument, Fault, Value,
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
        let storage = prepared.storage;
        let value = match prepared.operation {
            ArrayOperation::Length => NativeValue::Scalar(self.array_length_at(refs)?),
            ArrayOperation::FromFn => return self.array_from_fn(storage, refs, scalars),
            ArrayOperation::Index if storage.logical() != ArrayKind::Ref => {
                NativeValue::Scalar(self.scalar_array_index([refs, scalars])?)
            }
            ArrayOperation::Index => {
                let array = self.execution.scratch.refs[refs];
                let index = tail_index(self.execution.scratch.scalars[scalars])?;
                let heap = &mut self.execution.heap;
                // SAFETY: the rooted array uses this exact installed layout.
                let element = unsafe { heap.array_element_ref(array, index, storage.packed()) }
                    .map_err(array_fault)?;
                // SAFETY: the array retains any real edge until root registration.
                NativeValue::Ref(unsafe { heap.root(element) }?)
            }
            ArrayOperation::Fill => {
                let exec = self.execution;
                let input = if storage.logical() == ArrayKind::Ref {
                    let edge = exec.scratch.refs[refs + 1];
                    exec.reject_host_storage(&[edge])?;
                    ArrayValue::element_ref(edge, storage.packed())?
                } else {
                    ArrayValue::Scalar(exec.scratch.scalars[scalars])
                };
                // SAFETY: linking proved the exact element type. Both operands
                // remain rooted and no safepoint interrupts the commit.
                unsafe { exec.heap.array_fill(exec.scratch.refs[refs], input) }?;
                NativeValue::Scalar(0)
            }
            ArrayOperation::Copy => {
                let count = self.array_length_at(refs)? as u32;
                let exec = self.execution;
                let source = exec.scratch.refs[refs];
                let target = exec.allocate_array_storage(storage.physical(), count)?;
                // SAFETY: the source is a complete array rooted across the poll.
                // Copy and register the fresh allocation without a safepoint.
                unsafe {
                    exec.heap.array_copy(source, 0, target, 0, count as usize)?;
                    NativeValue::Ref(exec.heap.root(target)?)
                }
            }
            ArrayOperation::CopyFrom => {
                let count = self.array_length_at(refs)?;
                if count != self.array_length_at(refs + 1)? {
                    return Err(Fault::ArrayIndexOutOfBounds.into());
                }
                let exec = self.execution;
                let [target, source] = [exec.scratch.refs[refs], exec.scratch.refs[refs + 1]];
                // SAFETY: both complete arrays have the same verified type and
                // length. The shared move primitive also admits self-copy.
                unsafe { exec.heap.array_copy(source, 0, target, 0, count as usize) }?;
                NativeValue::Scalar(0)
            }
            ArrayOperation::CopyWithin => {
                let exec = self.execution;
                let slot = exec.scratch.refs[refs];
                let index = |i: usize| tail_index(exec.scratch.scalars[scalars + i]);
                // SAFETY: the rooted array is complete. The heap checks both
                // ranges before performing one overlap-safe move.
                unsafe {
                    exec.heap
                        .array_copy(slot, index(0)?, slot, index(1)?, index(2)?)
                }
                .map_err(array_fault)?;
                NativeValue::Scalar(0)
            }
        };
        Ok(NativeOutput::Value(value))
    }

    fn array_from_fn(
        self,
        storage: ArrayStorage,
        refs: usize,
        scalars: usize,
    ) -> Result<NativeOutput, NativeFault> {
        let exec = self.execution;
        let count =
            u32::try_from(exec.scratch.scalars[scalars]).map_err(|_| Fault::ArrayTooLong)?;
        let make = exec.scratch.refs[refs];
        let kind = storage.logical();
        // A Never callback can only terminate by diverging or trapping.
        // Admit an empty tail so the first invocation owns that behavior.
        let capacity = if kind == ArrayKind::Never { 0 } else { count };
        let array = exec.allocate_array_storage(storage.physical(), capacity)?;
        // SAFETY: root the private array before the first callback. GC skips
        // vacant edges and traces the initialized prefix. On any exit the root
        // is dropped without exposing the partially filled array to Script.
        let root = unsafe { exec.heap.root(array) }?;
        for i in 0..count {
            // SAFETY: the exact fn(u64) -> T argument is rooted below the
            // reentry suffix. No slice of the heap or banks spans this call.
            let value = unsafe { exec.reenter(make, &[Argument::Scalar(u64::from(i))]) }
                .map_err(|error| NativeFault::Execution(Arc::new(error)))?;
            // SAFETY: the array stays live through root and the result owns
            // any reference until its edge has been committed.
            match value {
                Value::Ref(child) if kind == ArrayKind::Ref => {
                    let edge = exec.heap.root_slot(child.root())?;
                    exec.reject_host_storage(&[edge])?;
                    unsafe {
                        exec.heap
                            .array_set_element_ref(array, i as usize, edge, storage.packed())
                    }?;
                }
                Value::Scalar(bits) if !matches!(kind, ArrayKind::Ref | ArrayKind::Never) => {
                    unsafe { exec.heap.array_set_scalar(array, i as usize, bits) }?;
                }
                Value::Unit if kind == ArrayKind::Unit => {}
                _ => return Err(Fault::InvalidAggregateLayout.into()),
            }
        }
        Ok(NativeOutput::Value(NativeValue::Ref(root)))
    }
}
