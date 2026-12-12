use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::SlotBank,
    word::{Opcode, read::PreparedInstruction},
};
use kagari_types::ty::{Ty, TyKind};

use crate::{
    code::aggregate::FieldTag,
    heap::{GcError, GcHeap, GcSlot, repeat::RepeatValue, roots::Root},
};

use super::{
    Argument, CallFrame, Execution, Fault, Returned, TypedRoot, Value, Vm,
    aggregate::{
        ReflectionAccessError, TailAllocation, check_reflection_type, read_field, read_tail_element,
    },
    check_execution_cancel, poll_heap,
};

impl Vm {
    pub(crate) fn reflect_get_index(
        &mut self,
        root: &TypedRoot,
        index: u64,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Value, ReflectionAccessError> {
        let receiver = self.heap.root_slot(root.root()).map_err(Fault::from)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        let index = tail_index(index)?;
        let bank = SlotBank::for_value(ty);
        let value = match root.ty().kind() {
            TyKind::Array(element) => {
                check_reflection_type(element, ty)?;
                // SAFETY: the exact typed root is live and the array's bank matches.
                unsafe { load_array_element(&self.heap, receiver, bank, index) }?
            }
            TyKind::Tuple(items) => {
                let position = TuplePosition::checked(items, index, ty, cancel)?;
                // SAFETY: the live tuple's verified type specifies every bank slot.
                unsafe {
                    read_field(
                        &self.heap,
                        receiver,
                        FieldTag::Tuple,
                        position.bank,
                        position.offset,
                    )
                }?
            }
            _ => return Err(ReflectionAccessError::NotIndexed),
        };
        // SAFETY: the receiver keeps this exact element alive until registration.
        unsafe { self.reflect_value(ty, value, cancel) }
    }

    pub(crate) fn reflect_set_index(
        &mut self,
        root: &TypedRoot,
        index: u64,
        (ty, value): (&Ty, Argument<'_>),
        cancel: &CancellationToken,
    ) -> Result<TypedRoot, ReflectionAccessError> {
        let receiver = self.heap.root_slot(root.root()).map_err(Fault::from)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        let index = tail_index(index)?;
        let result = match root.ty().kind() {
            TyKind::Array(element) => {
                check_reflection_type(element, ty)?;
                let value = self.reflect_argument(ty, value)?;
                self.with_execution([0, 0], cancel, |execution| {
                    execution.check_reflected_store(value)?;
                    // SAFETY: checked operands stay rooted. Bounds and ordinary
                    // Host storage checks run before the store commits.
                    unsafe { execution.store_tail_element(receiver, index, value) }
                        .map_err(store_fault)
                })?;
                root.root().clone()
            }
            TyKind::Tuple(items) => {
                let position = TuplePosition::checked(items, index, ty, cancel)?;
                let value = self.reflect_argument(ty, value)?;
                self.with_execution([0, 0], cancel, |execution| {
                    // SAFETY: the tuple and any replacement reference are held by
                    // the caller's external roots through the entire allocation.
                    unsafe { execution.replace_tuple_element(receiver, position, value) }
                })?
            }
            _ => return Err(ReflectionAccessError::NotIndexed),
        };
        Ok(TypedRoot {
            ty: root.ty().clone(),
            root: result,
        })
    }
}

struct TuplePosition {
    bank: SlotBank,
    offset: usize,
    counts: [usize; 2],
}

impl TuplePosition {
    fn checked(
        items: &[Ty],
        index: usize,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Self, ReflectionAccessError> {
        check_reflection_type(items.get(index).ok_or(Fault::ArrayIndexOutOfBounds)?, ty)?;
        // Logical order interleaves two tails. Count earlier members in the
        // selected bank and record both exact tail lengths for reconstruction.
        let bank = SlotBank::for_value(ty);
        let mut counts = [0; 2];
        let mut offset = 0;
        for (logical, item) in items.iter().enumerate() {
            if logical.is_multiple_of(1024) {
                check_execution_cancel(cancel)?;
            }
            let count = &mut counts[match SlotBank::for_value(item) {
                SlotBank::Ref => 0,
                SlotBank::Scalar => 1,
            }];
            if logical == index {
                offset = *count;
            }
            *count += 1;
        }
        Ok(Self {
            bank,
            offset,
            counts,
        })
    }
}

impl Execution<'_> {
    // The source tuple and any replacement edge must be externally rooted
    // throughout this call, including the allocation safepoint.
    unsafe fn replace_tuple_element(
        &mut self,
        receiver: GcSlot,
        position: TuplePosition,
        value: Returned,
    ) -> Result<Root, Fault> {
        let refs =
            unsafe { self.heap.tuple_refs(receiver) }.ok_or(Fault::InvalidAggregateLayout)?;
        let scalars = unsafe { self.heap.scalars(receiver) }?;
        if [refs.len(), scalars.len()] != position.counts {
            return Err(Fault::InvalidAggregateLayout);
        }
        let mut refs = copy_tail(refs, self.cancel)?;
        let mut scalars = copy_tail(scalars, self.cancel)?;
        match (position.bank, value) {
            (SlotBank::Ref, Returned::Ref(edge)) => {
                // Reflection requires a storable replacement even though an
                // ordinary tuple can carry a Host capability transiently.
                self.reject_host_storage(slice::from_ref(&edge))?;
                refs[position.offset] = edge;
            }
            (SlotBank::Scalar, Returned::Scalar(bits)) => scalars[position.offset] = bits,
            _ => return Err(Fault::InvalidAggregateLayout),
        }
        self.check_parkable(&refs, false)?;
        self.poll_tail(position.counts)?;
        self.check_cancel()?;
        // SAFETY: unchanged edges stay live through the input tuple; the new
        // edge has its own lease. Allocation and root registration do not collect.
        unsafe {
            let tuple = self.heap.alloc_tuple(&refs, &scalars)?;
            Ok(self.heap.root(tuple)?)
        }
    }

    pub(super) fn make_array(
        &mut self,
        frame: CallFrame,
        dst: u32,
        base: u32,
        count: u32,
        bank: SlotBank,
    ) -> Result<(), Fault> {
        let count = count as usize;
        let (bases, counts) = match bank {
            SlotBank::Ref => ([base, 0], [count, 0]),
            SlotBank::Scalar => ([0, base], [0, count]),
        };
        self.construct_tail(frame, dst, bases, TailAllocation::Ordinary(0), counts)
    }

    pub(super) fn repeat_array(
        &mut self,
        frame: CallFrame,
        dst: u32,
        src: u32,
        count: u32,
        bank: SlotBank,
    ) -> Result<(), Fault> {
        let refs = frame.ref_base as usize;
        let scalars = frame.scalar_base as usize;
        let count = u32::try_from(self.scratch.scalars[scalars + count as usize])
            .map_err(|_| Fault::ArrayTooLong)?;
        let value = match bank {
            SlotBank::Ref => {
                let value = self.scratch.refs[refs + src as usize];
                self.reject_host_storage(&[value])?;
                RepeatValue::Ref(value)
            }
            SlotBank::Scalar => RepeatValue::Scalar(self.scratch.scalars[scalars + src as usize]),
        };
        // SAFETY: a reference input stays in its verified frame local through
        // all polls, even when the instruction has a zero count. Checked ingress
        // and the literal pool establish the edge's ownership.
        let object = unsafe {
            self.heap.repeat_array(
                value,
                count,
                |heap, upcoming_bytes| poll_heap(heap, &self.scratch.refs, upcoming_bytes),
                || check_execution_cancel(self.cancel),
            )
        }
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::ArrayTooLong,
            fault => fault,
        })?;
        // ArrayRepeat does not consume a call window. Commit only the finished
        // array, without a safepoint between heap registration and this store.
        self.scratch.refs[refs + dst as usize] = object;
        Ok(())
    }

    /// Reads and scalar writes can skip effect dispatch on success. On
    /// fault the banks and array are unchanged for ordinary dispatch.
    #[inline(never)]
    pub(super) fn try_array_access(
        &mut self,
        instruction: &PreparedInstruction,
        refs: usize,
        scalars: usize,
    ) -> bool {
        let array = self.scratch.refs[refs + instruction.a() as usize];
        let bits = self.scratch.scalars[scalars + instruction.b() as usize];
        let Ok(index) = tail_index(bits) else {
            return false;
        };
        // SAFETY: the verified operation determines both banks. The array
        // stays rooted and no safepoint separates the access from the write.
        unsafe {
            self.try_transfer(
                array,
                index,
                instruction.opcode,
                [refs, scalars],
                instruction.c(),
            )
        }
    }

    pub(super) fn array_access(
        &mut self,
        [refs, scalars]: [usize; 2],
        opcode: Opcode,
        array: u32,
        index: u32,
        value: u32,
    ) -> Result<(), Fault> {
        let array = self.scratch.refs[refs + array as usize];
        // Signed scalars are sign-extended. A negative index therefore cannot
        // fit any u32-length tail, even on a 64-bit target.
        let bits = self.scratch.scalars[scalars + index as usize];
        let index = tail_index(bits)?;
        // SAFETY: the exact array and element types were independently verified;
        // active bank slots are live. Nothing collects or reenters during access.
        match opcode {
            Opcode::ArrayGetRef => {
                let Returned::Ref(edge) =
                    (unsafe { load_array_element(self.heap, array, SlotBank::Ref, index) })?
                else {
                    unreachable!("reference bank load");
                };
                self.scratch.refs[refs + value as usize] = edge;
            }
            Opcode::ArrayGetScalar => {
                let Returned::Scalar(bits) =
                    (unsafe { load_array_element(self.heap, array, SlotBank::Scalar, index) })?
                else {
                    unreachable!("scalar bank load");
                };
                self.scratch.scalars[scalars + value as usize] = bits;
            }
            Opcode::ArraySetRef => {
                let edge = self.scratch.refs[refs + value as usize];
                unsafe { self.store_tail_element(array, index, Returned::Ref(edge)) }
                    .map_err(store_fault)?;
            }
            Opcode::ArraySetScalar => {
                let bits = self.scratch.scalars[scalars + value as usize];
                unsafe { self.store_tail_element(array, index, Returned::Scalar(bits)) }
                    .map_err(store_fault)?;
            }
            _ => unreachable!("linked array access"),
        }
        Ok(())
    }
}

fn copy_tail<T: Copy>(tail: &[T], cancel: &CancellationToken) -> Result<Vec<T>, Fault> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(tail.len())
        .map_err(|_| Fault::AllocationFailure)?;
    for chunk in tail.chunks(1024) {
        check_execution_cancel(cancel)?;
        copy.extend_from_slice(chunk);
    }
    Ok(copy)
}

fn tail_index(bits: u64) -> Result<usize, Fault> {
    Ok(u32::try_from(bits).map_err(|_| Fault::ArrayIndexOutOfBounds)? as usize)
}

// `array` must stay live and `bank` must be its verified element bank.
unsafe fn load_array_element(
    heap: &GcHeap,
    array: GcSlot,
    bank: SlotBank,
    index: usize,
) -> Result<Returned, Fault> {
    unsafe { read_tail_element(heap, array, bank, index) }?.ok_or(Fault::ArrayIndexOutOfBounds)
}

fn store_fault(error: Fault) -> Fault {
    match error {
        Fault::Heap(GcError::InvalidIndex) => Fault::ArrayIndexOutOfBounds,
        error => error,
    }
}
