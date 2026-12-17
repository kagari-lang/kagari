use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, read::PreparedInstruction};
use kagari_exec::{
    abi::representation::SlotBank,
    heap::ArrayKind,
    layout::storage::{ArrayStorage, PackedEnum},
};
use kagari_types::ty::{Ty, TyKind};

use crate::{
    code::{PreparedFunc, aggregate::FieldTag},
    heap::{
        GcError, GcHeap, GcSlot,
        arrays::{ArrayInit, ArrayValue},
        roots::Root,
    },
};

use super::{
    Argument, CallFrame, Execution, Fault, Returned, TypedRoot, Value, Vm,
    aggregate::{ReflectionAccessError, check_reflection_type, read_field},
    check_execution_cancel, poll_with,
    scratch::Registers,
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
        let value = match root.ty().kind() {
            TyKind::Array(element) => {
                check_reflection_type(element, ty)?;
                let storage = self.active.code.packed_enums.array(element);
                // SAFETY: the exact typed root is live and the array's bank matches.
                unsafe { load_array_element(&self.heap, receiver, storage, index) }?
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
                let packed = self.active.code.packed_enums.array(element).packed();
                self.with_execution([0, 0], cancel, |execution| {
                    execution.check_reflected_store(value)?;
                    // SAFETY: checked operands stay rooted. Bounds and ordinary
                    // Host storage checks run before the store commits.
                    unsafe { execution.store_array_element(receiver, index, value, packed) }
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

    /// Private array storage is safe to trace. Never publish a fixed array
    /// until all its reference slots have been initialized.
    pub(super) fn allocate_array_storage(
        &mut self,
        kind: ArrayKind,
        count: u32,
    ) -> Result<GcSlot, Fault> {
        self.heap
            .alloc_array(kind, count, |heap, bytes| {
                // SAFETY: the complete outgoing window is live until publication.
                unsafe { self.scratch.poll_heap(heap, &self.image.code, bytes) }
            })
            .map_err(|error| match error {
                Fault::Heap(GcError::LayoutOverflow) => Fault::ArrayTooLong,
                error => error,
            })
    }

    pub(super) fn make_array(
        &mut self,
        frame: CallFrame,
        dst: u32,
        base: u32,
        count: u32,
        bank: SlotBank,
    ) -> Result<(), Fault> {
        let storage = self.body(frame).array_storage(dst);
        let object = match bank {
            SlotBank::Ref => {
                // Poll for the physical stride before borrowing the input
                // window. Quota faults still precede Host checks.
                let upcoming = self.heap.upcoming_array_bytes(storage.physical(), count)?;
                // SAFETY: all local or staged inputs remain rooted in the frame.
                unsafe { self.poll_heap(upcoming) }?;
                let start = frame.ref_base as usize + base as usize;
                let refs = &self.scratch.refs[start..start + count as usize];
                self.reject_host_storage(refs)?;
                if let Some(layout) = storage.packed() {
                    // Zero is private until every slot holds an initialized
                    // enum. Cancellation cannot collect or publish a prefix.
                    let array = self
                        .heap
                        .alloc_array(layout.kind(), count, |_, _| Ok::<_, Fault>(()))?;
                    for (index, &child) in refs.iter().enumerate() {
                        if index.is_multiple_of(1024) {
                            self.check_cancel()?;
                        }
                        // SAFETY: the private tail and admitted input are both
                        // live. No safepoint precedes publication.
                        unsafe {
                            self.heap
                                .array_set_element_ref(array, index, child, Some(layout))
                        }?;
                    }
                    array
                } else {
                    // SAFETY: the frame still roots every admitted input edge.
                    unsafe {
                        self.heap
                            .init_array(ArrayInit::Refs(refs), |_, _| Ok::<_, Fault>(()))
                    }?
                }
            }
            SlotBank::Scalar => {
                let start = frame.scalar_base as usize + base as usize;
                let (roots, scalars) = self.scratch.roots_and_scalars(&self.image.code);
                let init =
                    ArrayInit::Scalars(storage.physical(), &scalars[start..start + count as usize]);
                // SAFETY: the outgoing banks retain all inputs until publication.
                unsafe {
                    self.heap
                        .init_array(init, |heap, bytes| poll_with(heap, bytes, roots))
                }?
            }
        };
        self.publish_tail(frame, dst, object);
        Ok(())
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
        let storage = self.body(frame).array_storage(dst);
        let value = match bank {
            SlotBank::Ref => {
                let value = self.scratch.refs[refs + src as usize];
                self.reject_host_storage(&[value])?;
                match ArrayValue::element_ref(value, storage.packed())? {
                    ArrayValue::Ref(edge) => ArrayInit::RepeatRef(edge, count),
                    ArrayValue::Scalar(bits) => {
                        ArrayInit::RepeatScalar(storage.physical(), bits, count)
                    }
                }
            }
            SlotBank::Scalar => ArrayInit::RepeatScalar(
                storage.physical(),
                self.scratch.scalars[scalars + src as usize],
                count,
            ),
        };
        // SAFETY: a reference input stays in its verified frame local through
        // the poll, even when the instruction has a zero count. Checked ingress
        // and the literal pool establish the edge's ownership.
        let object = unsafe {
            self.heap.init_array(value, |heap, bytes| {
                self.scratch.poll_heap(heap, &self.image.code, bytes)
            })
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

    /// Reference stores can reject Host capabilities before the write.
    pub(super) fn set_array_ref(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let registers = self.scratch.registers(frame);
        let array = registers.refs[instruction.a() as usize];
        let index = tail_index(registers.scalars[instruction.b() as usize])?;
        let edge = registers.refs[instruction.c() as usize];
        // SAFETY: both verified operands stay rooted until the checked store.
        unsafe {
            self.store_array_element(
                array,
                index,
                Returned::Ref(edge),
                body.array_packing(instruction),
            )
        }
    }

    // Both operands are rooted, with the exact verified element type.
    #[inline]
    unsafe fn store_array_element(
        &mut self,
        array: GcSlot,
        index: usize,
        value: Returned,
        packed: Option<PackedEnum>,
    ) -> Result<(), Fault> {
        match value {
            Returned::Ref(edge) => {
                self.reject_host_storage(slice::from_ref(&edge))?;
                unsafe { self.heap.array_set_element_ref(array, index, edge, packed) }
            }
            Returned::Scalar(bits) => unsafe { self.heap.array_set_scalar(array, index, bits) },
            Returned::Group(_) => return Err(Fault::InvalidAggregateLayout),
            Returned::Unit => unreachable!("Unit occupies a zero scalar slot"),
        }
        .map_err(array_fault)
    }
}

impl Registers<'_> {
    /// The interpreter and projected effects consume the same linked operand.
    /// Reference stores enter here only when the actor has issued no Host
    /// handles. Other stores use the retention policy in `store_array_element`.
    #[inline(always)]
    pub(super) fn array_access(
        &mut self,
        heap: &mut GcHeap,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let array = self.refs[instruction.a() as usize];
        let index = instruction.b();
        let value = instruction.c();
        // Signed scalars are sign-extended. A negative index therefore cannot
        // fit any u32-length tail, even on a 64-bit target.
        let bits = self.scalars[index as usize];
        let index = tail_index(bits)?;
        // SAFETY: the exact array and element types were independently verified;
        // active bank slots are live. Nothing collects or reenters during access.
        match instruction.opcode() {
            Opcode::ArrayGetRef => {
                self.refs[value as usize] = unsafe {
                    heap.array_element_ref(array, index, body.array_packing(instruction))
                }
                .map_err(array_fault)?;
            }
            Opcode::ArraySetRef => {
                let edge = self.refs[value as usize];
                unsafe {
                    heap.array_set_element_ref(array, index, edge, body.array_packing(instruction))
                }
                .map_err(array_fault)?;
            }
            Opcode::ArrayGetScalar => {
                self.scalars[value as usize] =
                    unsafe { heap.array_scalar(array, index) }.map_err(array_fault)?;
            }
            Opcode::ArraySetScalar => {
                let bits = self.scalars[value as usize];
                unsafe { heap.array_set_scalar(array, index, bits) }.map_err(array_fault)?;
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

pub(super) fn tail_index(bits: u64) -> Result<usize, Fault> {
    Ok(u32::try_from(bits).map_err(|_| Fault::ArrayIndexOutOfBounds)? as usize)
}

// `array` must stay live and `storage` must be its verified element layout.
unsafe fn load_array_element(
    heap: &GcHeap,
    array: GcSlot,
    storage: ArrayStorage,
    index: usize,
) -> Result<Returned, Fault> {
    match storage.logical() {
        ArrayKind::Ref => {
            unsafe { heap.array_element_ref(array, index, storage.packed()) }.map(Returned::Ref)
        }
        _ => unsafe { heap.array_scalar(array, index) }.map(Returned::Scalar),
    }
    .map_err(array_fault)
}

pub(super) fn array_fault(error: GcError) -> Fault {
    match error {
        GcError::InvalidIndex => Fault::ArrayIndexOutOfBounds,
        error => Fault::Heap(error),
    }
}
