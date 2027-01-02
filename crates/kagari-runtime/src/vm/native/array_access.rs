//! Access to exact fixed arrays rooted in the outgoing Native window.

use kagari_exec::{heap::ArrayKind, layout::storage::ArrayStorage};
use std::sync::Arc;

use crate::{
    heap::{GcError, GcHeap, GcSlot, arrays::ArrayValue},
    native::{
        array::{ArrayOperation, PreparedArray},
        binding::{
            ManagedOutput, NativeArray, NativeFault, NativeOutput, NativeRef, NativeValue,
            ReferenceType,
        },
    },
    scalar::Scalar,
    vm::{
        Argument, Fault, TypedRoot, Value,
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

    /// Borrow an exact byte array until the next mutable context operation.
    pub fn bytes(&self, array: &NativeRef<'call, NativeArray<u8>>) -> Result<&[u8], NativeFault> {
        let slot = self.execution.scratch.refs[array.index()];
        // SAFETY: the exact argument remains rooted and the shared context
        // borrow excludes all mutation, reentry and collection.
        Ok(unsafe { self.execution.heap.array_slice(slot) }?)
    }

    /// Copy bytes into a fresh managed `[u8]` under the actor's heap quota.
    /// End any context input loan before allocating. Unlike `encode_value`,
    /// this does not convert a structural Rust value.
    pub fn alloc_bytes(
        &mut self,
        bytes: &[u8],
    ) -> Result<ManagedOutput<NativeArray<u8>>, NativeFault> {
        let count = u32::try_from(bytes.len()).map_err(|_| Fault::ArrayTooLong)?;
        let exec = &mut *self.execution;
        let slot = exec.allocate_array_storage(ArrayStorage::plain(ArrayKind::U8), count, false)?;
        // SAFETY: no safepoint precedes registration. The private scalar tail
        // cannot alias the input and stays rooted until the write completes.
        let root = unsafe {
            let root = exec.heap.root(slot)?;
            exec.heap.write_bytes(slot, 0, bytes)?;
            root
        };
        Ok(ManagedOutput::new(TypedRoot {
            ty: NativeArray::<u8>::ty(),
            root,
        }))
    }

    pub(crate) fn write_text(
        &mut self,
        array: &NativeRef<'call, NativeArray<u8>>,
        at: u64,
        source: &NativeRef<'call, str>,
        start: u64,
        end: u64,
    ) -> Result<(), NativeFault> {
        let text = self
            .string(source)?
            .get(tail_index(start)?..tail_index(end)?)
            .ok_or(Fault::ArrayIndexOutOfBounds)?;
        let slot = self.execution.scratch.refs[array.index()];
        // SAFETY: immutable String storage cannot alias the exclusive [u8] tail.
        unsafe {
            self.execution
                .heap
                .write_bytes(slot, tail_index(at)?, text.as_bytes())
        }
        .map_err(array_fault)?;
        Ok(())
    }

    pub(crate) fn write_char(
        &mut self,
        array: &NativeRef<'call, NativeArray<u8>>,
        at: u64,
        ch: char,
    ) -> Result<(), NativeFault> {
        let slot = self.execution.scratch.refs[array.index()];
        let mut bytes = [0; char::MAX_LEN_UTF8];
        // SAFETY: the stack encoding cannot alias this rooted [u8].
        unsafe {
            self.execution.heap.write_bytes(
                slot,
                tail_index(at)?,
                ch.encode_utf8(&mut bytes).as_bytes(),
            )
        }
        .map_err(array_fault)?;
        Ok(())
    }

    pub(crate) fn copy_prefix(
        &mut self,
        array: &NativeRef<'call, NativeArray<u8>>,
        source: &NativeRef<'call, NativeArray<u8>>,
        len: u64,
    ) -> Result<(), NativeFault> {
        let refs = &self.execution.scratch.refs;
        // SAFETY: both rooted arrays have complete u8 tails. The heap
        // checks both extents and permits overlapping regions.
        unsafe {
            self.execution.heap.array_copy(
                refs[source.index()],
                0,
                refs[array.index()],
                0,
                tail_index(len)?,
            )
        }
        .map_err(array_fault)?;
        Ok(())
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
                // SAFETY: the installed argument remains rooted through a
                // possible leaf allocation. Register before another poll.
                unsafe {
                    let element =
                        self.execution
                            .load_array_ref(array, index, storage, array_fault)?;
                    NativeValue::Ref(self.execution.heap.root(element)?)
                }
            }
            ArrayOperation::Fill if storage.physical() == ArrayKind::Product => {
                let exec = self.execution;
                let plan = exec
                    .image
                    .code
                    .descriptors
                    .storage_layouts
                    .product(storage)
                    .ok_or(Fault::InvalidAggregateLayout)?;
                let array = exec.scratch.refs[refs];
                let child = exec.scratch.refs[refs + 1];
                // SAFETY: these exact arguments are disjoint. No edges are
                // retained by the initialized scalar-only array.
                unsafe {
                    exec.heap.with_product(child, plan.words(), |heap, words| {
                        heap.array_fill_product(array, plan, words)
                    })
                }?;
                NativeValue::Scalar(0)
            }
            ArrayOperation::Fill => {
                let exec = self.execution;
                let input = if storage.logical() == ArrayKind::Ref {
                    let edge = exec.scratch.refs[refs + 1];
                    exec.array_ref_input(edge, storage, Fault::from)?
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
                let target = exec.allocate_array_storage(storage, count, false)?;
                // SAFETY: the source is a complete array rooted across the poll.
                // Copy and register the fresh allocation without a safepoint.
                unsafe {
                    exec.heap.array_copy(source, 0, target, 0, count as usize)?;
                    NativeValue::Ref(exec.heap.root(target)?)
                }
            }
            ArrayOperation::CopyFrom | ArrayOperation::CopyWithin => {
                let exec = self.execution;
                // SAFETY: linked fixed arrays and scalar inputs stay live through commit.
                unsafe {
                    prepared.move_slots(
                        exec.heap,
                        &exec.scratch.refs[refs..],
                        &exec.scratch.scalars[scalars..],
                    )
                }?;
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
        let array = exec.allocate_array_storage(storage, capacity, false)?;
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
                    unsafe {
                        exec.insert_array_ref(array, i as usize, 0, edge, storage, array_fault)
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

impl PreparedArray {
    /// # Safety
    /// Borrow complete rooted arrays with identical verified element types.
    /// Both ranges are checked before the single overlap-safe commit.
    pub(in crate::vm) unsafe fn move_slots(
        self,
        heap: &mut GcHeap,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<(), Fault> {
        let dst = refs[0];
        match self.operation {
            ArrayOperation::CopyFrom => {
                let count = unsafe { heap.array_len(dst) }?;
                if count != unsafe { heap.array_len(refs[1]) }? {
                    return Err(Fault::ArrayIndexOutOfBounds);
                }
                unsafe { heap.array_copy(refs[1], 0, dst, 0, count) }?;
                Ok(())
            }
            ArrayOperation::CopyWithin => {
                let index = |i: usize| tail_index(scalars[i]);
                unsafe { heap.array_copy(dst, index(0)?, dst, index(1)?, index(2)?) }
                    .map_err(array_fault)
            }
            _ => Err(Fault::InvalidEntry),
        }
    }
}
