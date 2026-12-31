use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, read::PreparedInstruction};
use kagari_exec::{
    abi::representation::SlotBank,
    heap::ArrayKind,
    layout::{
        storage::{ArrayStorage, Product, StorageLayouts},
        transport::{GroupLayout, ScalarGroup, WideEnum},
    },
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
    aggregate::value::Components,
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
                let storage = self
                    .view
                    .revision
                    .code
                    .descriptors
                    .storage_layouts
                    .array(element);
                if matches!(storage.physical(), ArrayKind::Wide | ArrayKind::Product) {
                    return self.with_execution([0, 0], cancel, |execution| {
                        // SAFETY: the external receiver stays rooted across the
                        // conversion. A fresh scalar leaf retains no other edges.
                        let slot = unsafe {
                            execution.load_array_ref(receiver, index, storage, array_fault)
                        }?;
                        execution.check_cancel()?;
                        // SAFETY: register the fresh leaf before any safepoint.
                        let root = unsafe { execution.heap.root(slot) }.map_err(Fault::from)?;
                        Ok(Value::Ref(TypedRoot {
                            ty: ty.clone(),
                            root,
                        }))
                    });
                }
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
                let storage = self
                    .view
                    .revision
                    .code
                    .descriptors
                    .storage_layouts
                    .array(element);
                self.with_execution([0, 0], cancel, |execution| {
                    execution.check_reflected_store(value)?;
                    // SAFETY: checked operands stay rooted. Bounds and ordinary
                    // Host storage checks run before the store commits.
                    unsafe { execution.store_array_element(receiver, index, value, storage, false) }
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
        storage: ArrayStorage,
        count: u32,
        buffer: bool,
    ) -> Result<GcSlot, Fault> {
        let poll = |heap: &mut GcHeap, bytes| {
            // SAFETY: the complete outgoing window is live until publication.
            unsafe { self.scratch.poll_heap(heap, &self.image.code, bytes) }
        };
        if let Some(plan) = self.image.code.descriptors.storage_layouts.product(storage) {
            self.heap.alloc_product_array(plan, count, buffer, poll)
        } else {
            self.heap.alloc_array(storage.physical(), count, poll)
        }
        .map_err(allocation_fault)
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
            _ if storage.physical() == ArrayKind::Product => {
                self.product_literal(frame, storage, base, count, bank)?
            }
            SlotBank::Ref => {
                // Poll for the physical stride before borrowing the input
                // window. Quota faults still precede Host checks.
                let upcoming = self.heap.upcoming_array_bytes(storage.physical(), count)?;
                // SAFETY: all local or staged inputs remain rooted in the frame.
                unsafe { self.poll_heap(upcoming) }?;
                let start = frame.ref_base as usize + base as usize;
                let refs = &self.scratch.refs[start..start + count as usize];
                self.reject_host_storage(refs)?;
                if storage.physical() != ArrayKind::Ref {
                    // Zero is private until every slot holds an initialized
                    // enum. Cancellation cannot collect or publish a prefix.
                    let array = self
                        .heap
                        .alloc_array(storage.physical(), count, |_, _| Ok::<_, Fault>(()))?;
                    for index in 0..count as usize {
                        if index.is_multiple_of(1024) {
                            self.check_cancel()?;
                        }
                        // SAFETY: the private tail and admitted input are both
                        // live. No safepoint precedes publication.
                        let child = self.scratch.refs[start + index];
                        unsafe {
                            self.insert_array_ref(array, index, 0, child, storage, array_fault)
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
                let init = if storage.physical() == ArrayKind::Wide {
                    ArrayInit::Wide(
                        scalars[start..start + count as usize * 2]
                            .as_chunks::<2>()
                            .0,
                    )
                } else {
                    ArrayInit::Scalars(storage.physical(), &scalars[start..start + count as usize])
                };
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

    fn product_literal(
        &mut self,
        frame: CallFrame,
        storage: ArrayStorage,
        base: u32,
        count: u32,
        bank: SlotBank,
    ) -> Result<GcSlot, Fault> {
        let plan = self
            .image
            .code
            .descriptors
            .storage_layouts
            .product(storage)
            .expect("linked product array");
        let array = self.allocate_array_storage(storage, count, false)?;
        let first = frame.scalar_base as usize + base as usize;
        let refs = frame.ref_base as usize + base as usize;
        // Product layouts have no edges. The allocation poll above ran
        // before borrowing the rooted input bank. All following checks are
        // non-collecting until the complete private array is published.
        for index in 0..count as usize {
            if index.is_multiple_of(1024) {
                self.check_cancel()?;
            }
            // SAFETY: each input is either a disjoint nominal value or an
            // entire scalar span established by the linked frame.
            unsafe {
                match bank {
                    SlotBank::Ref => {
                        let child = self.scratch.refs[refs + index];
                        self.heap.with_product(child, plan.words(), |heap, words| {
                            heap.array_insert_product(array, index, 0, plan, words)
                        })?;
                    }
                    SlotBank::Scalar => {
                        let at = first + index * plan.words();
                        let words = &self.scratch.scalars[at..at + plan.words()];
                        self.heap
                            .array_insert_product(array, index, 0, plan, words)?;
                    }
                }
            }
        }
        Ok(array)
    }

    pub(super) fn repeat_array(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let (dst, src, count) = (instruction.a(), instruction.b(), instruction.c());
        let refs = frame.ref_base as usize;
        let scalars = frame.scalar_base as usize;
        let count = u32::try_from(self.scratch.scalars[scalars + count as usize])
            .map_err(|_| Fault::ArrayTooLong)?;
        let storage = self.body(frame).array_storage(dst);
        let value = match instruction.opcode() {
            Opcode::ArrayRepeatRef => {
                let value = self.scratch.refs[refs + src as usize];
                if let Some(plan) = self.image.code.descriptors.storage_layouts.product(storage) {
                    let array = self.allocate_array_storage(storage, count, false)?;
                    // SAFETY: the exact immutable operand remains rooted through
                    // allocation and is separate from the new scalar-only tail.
                    unsafe {
                        self.heap.with_product(value, plan.words(), |heap, words| {
                            heap.array_fill_product(array, plan, words)
                        })?;
                    }
                    self.scratch.refs[refs + dst as usize] = array;
                    return Ok(());
                }
                self.reject_host_storage(&[value])?;
                match self.array_ref_input(value, storage, Fault::from)? {
                    ArrayValue::Wide(tag, bits) => {
                        ArrayInit::RepeatWide([u64::from(tag), bits], count)
                    }
                    ArrayValue::Ref(edge) => ArrayInit::RepeatRef(edge, count),
                    ArrayValue::Scalar(bits) => {
                        ArrayInit::RepeatScalar(storage.physical(), bits, count)
                    }
                }
            }
            Opcode::ArrayRepeatScalar => ArrayInit::RepeatScalar(
                storage.physical(),
                self.scratch.scalars[scalars + src as usize],
                count,
            ),
            _ => unreachable!("verified array repeat"),
        };
        self.repeat(frame, dst, value)
    }

    pub(super) fn repeat_split(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
        home: u32,
        layout: Element<'_>,
    ) -> Result<(), Fault> {
        let scalars = frame.scalar_base as usize;
        let first = scalars + home as usize;
        let count = u32::try_from(self.scratch.scalars[scalars + instruction.c() as usize])
            .map_err(|_| Fault::ArrayTooLong)?;
        if let Element::Product(plan) = layout {
            let storage = self.body(frame).array_storage(instruction.a());
            let array = self.allocate_array_storage(storage, count, false)?;
            let words = &self.scratch.scalars[first..first + plan.words()];
            // SAFETY: the full verified range is disjoint from the new array.
            unsafe { self.heap.array_fill_product(array, plan, words) }?;
            self.scratch.refs[frame.ref_base as usize + instruction.a() as usize] = array;
            return Ok(());
        }
        let pair = [self.scratch.scalars[first], self.scratch.scalars[first + 1]];
        self.repeat(frame, instruction.a(), ArrayInit::RepeatWide(pair, count))
    }

    fn repeat(&mut self, frame: CallFrame, dst: u32, value: ArrayInit<'_>) -> Result<(), Fault> {
        let refs = frame.ref_base as usize;
        // SAFETY: a reference input stays in its verified frame local through
        // the poll, even when the instruction has a zero count. Checked ingress
        // and the literal pool establish the edge's ownership.
        let object = unsafe {
            self.heap.init_array(value, |heap, bytes| {
                self.scratch.poll_heap(heap, &self.image.code, bytes)
            })
        }
        .map_err(allocation_fault)?;
        // ArrayRepeat does not consume a call window. Commit only the finished
        // array, without a safepoint between heap registration and this store.
        self.scratch.refs[refs + dst as usize] = object;
        Ok(())
    }

    /// Load into a managed destination after the caller has published the
    /// current PC and all input roots. A wide read may need a fresh leaf.
    pub(super) fn get_array_ref(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let registers = self.scratch.registers(frame);
        let array = registers.refs[instruction.a() as usize];
        let index = tail_index(registers.scalars[instruction.b() as usize])?;
        let storage = body.array_transfer(instruction);
        if PreparedFunc::discards_empty_read(instruction) {
            let plan = self
                .image
                .code
                .descriptors
                .storage_layouts
                .product(storage)
                .ok_or(Fault::InvalidEntry)?;
            // SAFETY: the rooted fixed array has this exact zero-word plan.
            // Check bounds, layout and occupancy without publishing a result.
            return unsafe { self.heap.array_product(array, index, plan, &mut []) }
                .map_err(array_fault);
        }
        // SAFETY: the checked receiver stays rooted across conversion.
        let value = unsafe { self.load_array_ref(array, index, storage, array_fault) }?;
        self.scratch.refs[frame.ref_base as usize + instruction.c() as usize] = value;
        Ok(())
    }

    /// # Safety
    /// The exact receiver remains rooted through any allocation. Register
    /// the result before polling again. Only access faults are translated
    /// to the owner's vacancy or bounds error, never conversion failures.
    pub(super) unsafe fn load_array_ref(
        &mut self,
        array: GcSlot,
        index: usize,
        storage: ArrayStorage,
        fault: fn(GcError) -> Fault,
    ) -> Result<GcSlot, Fault> {
        if let Some(plan) = self.image.code.descriptors.storage_layouts.product(storage) {
            // Bounds and vacancy traps precede quota admission. The caller's
            // receiver stays rooted. A poll cannot run Script or move a slot.
            unsafe { self.heap.array_occupied(array, index) }.map_err(fault)?;
            self.poll_tail([0, plan.words()])?;
            let epoch = self.native_descriptors().epoch();
            // SAFETY: decode the complete, occupied element directly into
            // the fresh scalar tail. No borrowed slice crosses the poll.
            return Ok(unsafe { self.heap.alloc_array_product(epoch, array, index, plan) }?);
        }
        if let Some(layout) = storage.wide() {
            let pair = unsafe { self.heap.array_wide(array, index) }.map_err(fault)?;
            return self.box_array_pair(layout, pair);
        }
        unsafe { self.heap.array_element_ref(array, index, storage.packed()) }.map_err(fault)
    }

    pub(super) fn box_array_pair(
        &mut self,
        layout: WideEnum,
        pair: [u64; 2],
    ) -> Result<GcSlot, Fault> {
        if !layout.valid(pair) {
            return Err(Fault::InvalidAggregateLayout);
        }
        self.materialize(GroupLayout::Enum(layout), Components::pair(pair))
    }

    /// Encode a rooted, admitted input before the first write or shift.
    /// Reading the managed leaf and validating its shape cannot collect.
    pub(super) fn array_ref_input(
        &self,
        child: GcSlot,
        storage: ArrayStorage,
        fault: fn(GcError) -> Fault,
    ) -> Result<ArrayValue, Fault> {
        if let Some(layout) = storage.wide() {
            let ScalarGroup::Two(pair) = self.components(GroupLayout::Enum(layout), child)?.words
            else {
                return Err(Fault::InvalidAggregateLayout);
            };
            return ArrayValue::wide(pair).map_err(fault);
        }
        ArrayValue::element_ref(child, storage.packed()).map_err(fault)
    }

    /// # Safety
    /// The receiver and admitted input must be live. The caller checks
    /// retention policy before supplying a physical reference. Only
    /// a private Buffer can shift successors when committing the store.
    pub(super) unsafe fn insert_array_ref(
        &mut self,
        array: GcSlot,
        index: usize,
        count: usize,
        child: GcSlot,
        storage: ArrayStorage,
        fault: fn(GcError) -> Fault,
    ) -> Result<(), Fault> {
        if let Some(plan) = self.image.code.descriptors.storage_layouts.product(storage) {
            // SAFETY: the rooted product cannot alias its destination array.
            return unsafe {
                self.heap.with_product(child, plan.words(), |heap, words| {
                    heap.array_insert_product(array, index, count, plan, words)
                })
            }
            .map_err(fault);
        }
        let input = self.array_ref_input(child, storage, fault)?;
        unsafe { self.heap.array_shift_right(array, index, count, input) }.map_err(fault)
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
                body.array_transfer(instruction),
                instruction.dispatch.storage_safe(),
            )
        }
    }

    // Both operands are rooted, with the exact verified element type.
    #[inline]
    pub(super) unsafe fn store_array_element(
        &mut self,
        array: GcSlot,
        index: usize,
        value: Returned,
        storage: ArrayStorage,
        storage_safe: bool,
    ) -> Result<(), Fault> {
        match value {
            Returned::Ref(edge) => {
                if !storage_safe {
                    self.reject_host_storage(slice::from_ref(&edge))?;
                }
                return unsafe {
                    self.insert_array_ref(array, index, 0, edge, storage, array_fault)
                };
            }
            Returned::Scalar(bits) => unsafe { self.heap.array_set_scalar(array, index, bits) },
            Returned::Unit => unreachable!("Unit occupies a zero scalar slot"),
        }
        .map_err(array_fault)
    }
}

/// Element codecs accepting a complete scalar span, selected only for
/// matching homes. Arrays and sealed Buffer methods share this transfer.
#[derive(Clone, Copy)]
pub(super) enum Element<'a> {
    Wide,
    Product(&'a Product),
}

impl<'a> Element<'a> {
    pub(super) fn split(layouts: &'a StorageLayouts, storage: ArrayStorage) -> Option<Self> {
        match storage.physical() {
            ArrayKind::Wide => Some(Self::Wide),
            ArrayKind::Product => layouts.product(storage).map(Self::Product),
            _ => None,
        }
    }

    pub(super) fn words(self) -> usize {
        match self {
            Self::Wide => 2,
            Self::Product(plan) => plan.words(),
        }
    }

    /// # Safety
    /// The live receiver has the linked element layout. The checked
    /// destination is disjoint and spans all components.
    #[inline]
    pub(super) unsafe fn read(
        self,
        heap: &GcHeap,
        slot: GcSlot,
        index: usize,
        words: &mut [u64],
    ) -> Result<(), GcError> {
        match self {
            Self::Wide => {
                words.copy_from_slice(&unsafe { heap.array_wide(slot, index) }?);
                Ok(())
            }
            Self::Product(plan) => unsafe { heap.array_product(slot, index, plan, words) },
        }
    }

    /// # Safety
    /// The live, writable receiver has the linked element layout. Only a
    /// Buffer may shift. The complete disjoint span holds an admitted input.
    #[inline]
    pub(super) unsafe fn insert(
        self,
        heap: &mut GcHeap,
        slot: GcSlot,
        index: usize,
        count: usize,
        words: &[u64],
    ) -> Result<(), GcError> {
        match self {
            Self::Wide => {
                let pair = [words[0], words[1]];
                if count == 0 {
                    unsafe { heap.array_set_wide(slot, index, pair) }
                } else {
                    unsafe { heap.array_shift_right(slot, index, count, ArrayValue::wide(pair)?) }
                }
            }
            Self::Product(plan) => unsafe {
                heap.array_insert_product(slot, index, count, plan, words)
            },
        }
    }
}

impl Registers<'_> {
    /// An initialized fixed array has no vacant elements. The verifier
    /// matched its declaration to the exact component layout.
    #[inline]
    pub(super) fn split_access(
        &mut self,
        heap: &mut GcHeap,
        instruction: &PreparedInstruction,
        home: u32,
        layout: Element<'_>,
    ) -> Result<(), Fault> {
        let array = self.refs[instruction.a() as usize];
        let index = tail_index(self.scalars[instruction.b() as usize])?;
        let first = home as usize;
        let words = &mut self.scalars[first..first + layout.words()];
        // SAFETY: the verified receiver is live. Both operations check bounds
        // before commit and neither can collect or retain a payload address.
        match instruction.opcode() {
            Opcode::ArrayGetRef => unsafe { layout.read(heap, array, index, words) },
            Opcode::ArraySetRef => unsafe { layout.insert(heap, array, index, 0, words) },
            _ => unreachable!("verified grouped array transfer"),
        }
        .map_err(array_fault)
    }

    /// The interpreter and projected effects consume the same linked operand.
    /// Reference stores require a safe carrier or an actor without handles.
    /// Other stores use the dynamic check in `store_array_element`.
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
                    heap.array_element_ref(array, index, body.array_transfer(instruction).packed())
                }
                .map_err(array_fault)?;
            }
            Opcode::ArraySetRef => {
                let edge = self.refs[value as usize];
                unsafe {
                    heap.array_set_element_ref(
                        array,
                        index,
                        edge,
                        body.array_transfer(instruction).packed(),
                    )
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
pub(super) unsafe fn load_array_element(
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

pub(super) fn allocation_fault(error: Fault) -> Fault {
    match error {
        Fault::Heap(GcError::LayoutOverflow) => Fault::ArrayTooLong,
        error => error,
    }
}

pub(super) fn array_fault(error: GcError) -> Fault {
    match error {
        GcError::InvalidIndex => Fault::ArrayIndexOutOfBounds,
        error => Fault::Heap(error),
    }
}
