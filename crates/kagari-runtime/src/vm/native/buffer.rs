//! Sealed Alloc Buffer primitives. The caller supplies a verified live argument
//! window and must publish the returned carrier before another safepoint.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::native::BufferMethod as BufferOperation, heap::ArrayKind, layout::frame::WORDS,
};

use crate::{
    heap::{GcError, GcHeap, GcSlot, arrays::ArrayValue},
    native::array::PreparedBuffer,
    vm::{
        Execution, Fault, Returned,
        arrays::{Element, array_fault, tail_index},
        check_execution_cancel,
        scratch::Registers,
    },
};

impl Registers<'_> {
    /// Read or write the element at its verified scalar home. A VM home
    /// need not follow the ordinary scalar arguments of the sealed method.
    /// The caller owns the entry poll and retires the window on every exit.
    #[inline]
    pub(in crate::vm) fn split_buffer(
        &mut self,
        heap: &mut GcHeap,
        operation: BufferOperation,
        layout: Element<'_>,
        [receiver, source, element]: [usize; 3],
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let width = layout.words();
        let receiver = self.refs[receiver];
        // SAFETY: the linked call roots the receiver and establishes the
        // element layout. No operation can collect or call script. The heap
        // validates bounds and vacancies before committing the transfer.
        let at = tail_index(self.scalars[source])?;
        match operation {
            BufferOperation::Read => {
                let dst = &mut self.scalars[element..element + width];
                if !EXECUTION_CANCELLATION {
                    return unsafe { layout.read(heap, receiver, at, dst) }.map_err(buffer_fault);
                }
                // A cancellation before publication preserves the old
                // destination, including when it aliases an input.
                let mut staging = [0; WORDS];
                let words = staging.get_mut(..width).ok_or(Fault::InvalidEntry)?;
                unsafe { layout.read(heap, receiver, at, words) }.map_err(buffer_fault)?;
                check_execution_cancel(cancel)?;
                dst.copy_from_slice(words);
                Ok(())
            }
            BufferOperation::Write | BufferOperation::ShiftRight => {
                let count = if operation == BufferOperation::ShiftRight {
                    tail_index(self.scalars[source + 1])?
                } else {
                    0
                };
                let words = &self.scalars[element..element + width];
                unsafe { layout.insert(heap, receiver, at, count, words) }.map_err(buffer_fault)
            }
            BufferOperation::Fill => {
                self.split_buffer_fill(heap, layout, receiver, at, source, element)
            }
            _ => Err(Fault::InvalidEntry),
        }
    }

    #[inline(never)]
    fn split_buffer_fill(
        &self,
        heap: &mut GcHeap,
        layout: Element<'_>,
        receiver: GcSlot,
        start: usize,
        source: usize,
        element: usize,
    ) -> Result<(), Fault> {
        let count = tail_index(self.scalars[source + 1])?;
        // SAFETY: the verified receiver remains rooted and the scalar home
        // is disjoint from the tail. Empty edits never inspect that home.
        unsafe { heap.array_range(receiver, start, count) }.map_err(buffer_fault)?;
        if count == 0 {
            return Ok(());
        }
        let words = &self.scalars[element..element + layout.words()];
        match layout {
            Element::Wide => {
                let value = ArrayValue::wide([words[0], words[1]]).map_err(buffer_fault)?;
                unsafe { heap.array_fill_range(receiver, start, count, value) }
            }
            Element::Product(plan) => unsafe {
                heap.array_fill_product_range(receiver, start, count, plan, words)
            },
        }
        .map_err(buffer_fault)
    }
}

impl PreparedBuffer {
    /// Wide and Product values need conversion or a split scalar home.
    #[inline]
    pub(super) fn is_transfer(self) -> bool {
        match self.operation {
            BufferOperation::Capacity => true,
            BufferOperation::Read | BufferOperation::Write => !matches!(
                self.storage.physical(),
                ArrayKind::Wide | ArrayKind::Product
            ),
            _ => self.is_move(),
        }
    }

    /// # Safety
    /// The caller borrows this linked transfer's initialized windows and
    /// roots all operands until the checked operation completes.
    #[inline]
    pub(super) unsafe fn transfer(
        self,
        heap: &mut GcHeap,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<Returned, Fault> {
        let receiver = refs[0];
        if self.operation == BufferOperation::Capacity {
            return Ok(Returned::Scalar(unsafe { heap.array_len(receiver) }? as u64));
        }
        if self.is_move() {
            // SAFETY: these moves share the same verified windows and
            // commit atomically even when source and destination alias.
            return unsafe { self.move_slots(heap, refs, scalars) }.map(|()| Returned::Unit);
        }
        let at = tail_index(scalars[0])?;
        let kind = self.storage.logical();
        if self.operation == BufferOperation::Read {
            if kind == ArrayKind::Ref {
                return unsafe { heap.array_element_ref(receiver, at, self.storage.packed()) }
                    .map(Returned::Ref)
                    .map_err(buffer_fault);
            }
            let bits = unsafe { heap.array_scalar(receiver, at) }.map_err(buffer_fault)?;
            return Ok(if kind == ArrayKind::Unit {
                Returned::Unit
            } else {
                Returned::Scalar(bits)
            });
        }
        // The heap commits the checked reference and its barrier together.
        let value = if kind == ArrayKind::Ref {
            ArrayValue::element_ref(refs[1], self.storage.packed()).map_err(buffer_fault)?
        } else {
            ArrayValue::Scalar(scalars[1])
        };
        unsafe { heap.array_set_value(receiver, at, value) }.map_err(buffer_fault)?;
        Ok(Returned::Unit)
    }
}

impl Execution<'_> {
    pub(super) fn buffer_operation(
        &mut self,
        prepared: PreparedBuffer,
        [refs, scalars]: [usize; 2],
    ) -> Result<Returned, Fault> {
        if prepared.is_transfer() {
            // SAFETY: selected calls and machine callbacks supply the same
            // exact windows as the register interpreter.
            return unsafe {
                prepared.transfer(
                    self.heap,
                    &self.scratch.refs[refs..],
                    &self.scratch.scalars[scalars..],
                )
            };
        }
        let kind = prepared.storage.logical();
        // New has no receiver; Capacity has no scalar arguments. Only access
        // the bank coordinates established by the selected signature.
        let receiver = || self.scratch.refs[refs];
        let index = |offset: usize| tail_index(self.scratch.scalars[scalars + offset]);
        match prepared.operation {
            BufferOperation::New => {
                let count = u32::try_from(self.scratch.scalars[scalars])
                    .map_err(|_| Fault::ArrayTooLong)?;
                if kind == ArrayKind::Never && count != 0 {
                    return Err(Fault::Trap);
                }
                return self
                    .allocate_array_storage(prepared.storage, count, true)
                    .map(Returned::Ref);
            }
            BufferOperation::ToArray => {
                return self
                    .buffer_prefix(prepared, receiver(), index(0)?)
                    .map(Returned::Ref);
            }
            BufferOperation::Capacity => unreachable!("register transfer"),
            BufferOperation::Read => {
                let at = index(0)?;
                // SAFETY: the published receiver survives managed conversion.
                return unsafe {
                    self.load_array_ref(receiver(), at, prepared.storage, buffer_fault)
                }
                .map(Returned::Ref);
            }
            op @ (BufferOperation::Write | BufferOperation::ShiftRight) => {
                let start = index(0)?;
                let (count, value_offset) = match op {
                    BufferOperation::Write => (0, 1),
                    _ => (index(1)?, 2),
                };
                if kind == ArrayKind::Ref {
                    let child = self.scratch.refs[refs + 1];
                    // SAFETY: the linked receiver and complete input stay
                    // rooted through the single checked store or insertion.
                    unsafe {
                        self.insert_array_ref(
                            receiver(),
                            start,
                            count,
                            child,
                            prepared.storage,
                            buffer_fault,
                        )
                    }?;
                    return Ok(Returned::Unit);
                }
                let value = ArrayValue::Scalar(self.scratch.scalars[scalars + value_offset]);
                // SAFETY: both operands remain rooted. The heap checks the
                // whole span and the incoming encoding before moving any slot.
                unsafe { self.heap.array_shift_right(receiver(), start, count, value) }
            }
            BufferOperation::Fill => return self.buffer_fill(&prepared, refs, scalars),
            BufferOperation::Copy
            | BufferOperation::Release
            | BufferOperation::Swap
            | BufferOperation::ShiftLeft => unreachable!("register transfer"),
        }
        .map_err(buffer_fault)?;
        Ok(Returned::Unit)
    }

    // Keep bulk encoding and its Product borrow out of the per-element frame.
    #[inline(never)]
    fn buffer_fill(
        &mut self,
        prepared: &PreparedBuffer,
        refs: usize,
        scalars: usize,
    ) -> Result<Returned, Fault> {
        let array = self.scratch.refs[refs];
        let start = tail_index(self.scratch.scalars[scalars])?;
        let count = tail_index(self.scratch.scalars[scalars + 1])?;
        // SAFETY: the linked receiver stays rooted through the range
        // check and commit. An empty edit never inspects the carrier.
        unsafe { self.heap.array_range(array, start, count) }.map_err(buffer_fault)?;
        if count == 0 {
            return Ok(Returned::Unit);
        }
        let storage = prepared.storage;
        if storage.physical() == ArrayKind::Product {
            let plan = self
                .image
                .code
                .descriptors
                .storage_layouts
                .product(storage)
                .ok_or(Fault::InvalidAggregateLayout)?;
            let child = self.scratch.refs[refs + 1];
            // SAFETY: the immutable product is disjoint from the Buffer.
            // Its complete scalar tail stays live without a safepoint.
            unsafe {
                self.heap.with_product(child, plan.words(), |heap, words| {
                    heap.array_fill_product_range(array, start, count, plan, words)
                })
            }
        } else {
            let value = if storage.logical() == ArrayKind::Ref {
                self.array_ref_input(self.scratch.refs[refs + 1], storage, buffer_fault)?
            } else {
                ArrayValue::Scalar(self.scratch.scalars[scalars + 2])
            };
            // SAFETY: the argument bank retains any edge through the range barrier.
            unsafe { self.heap.array_fill_range(array, start, count, value) }
        }
        .map_err(buffer_fault)?;
        Ok(Returned::Unit)
    }

    // Keep the two cancellable bulk passes out of the per-element frame.
    #[inline(never)]
    fn buffer_prefix(
        &mut self,
        prepared: PreparedBuffer,
        source: GcSlot,
        count: usize,
    ) -> Result<GcSlot, Fault> {
        // SAFETY: the receiver is a linked Buffer<T> rooted in the argument bank.
        let capacity = unsafe { self.heap.array_len(source) }?;
        if count > capacity {
            return Err(Fault::ArrayIndexOutOfBounds);
        }
        const CHUNK: usize = 1024;
        let kind = prepared.storage.logical();
        if kind == ArrayKind::Ref {
            for start in (0..count).step_by(CHUNK) {
                self.check_cancel()?;
                for index in start..start.saturating_add(CHUNK).min(count) {
                    // Check vacancies before allocating. Only sealed writes
                    // introduce nonzero codes. The copy preserves them verbatim.
                    // SAFETY: the linked layout fixes the rooted source bank.
                    if prepared.storage.physical() == ArrayKind::Product {
                        unsafe { self.heap.array_occupied(source, index) }.map_err(buffer_fault)?;
                    } else if prepared.storage.physical() == ArrayKind::Wide {
                        unsafe { self.heap.array_wide(source, index) }.map_err(buffer_fault)?;
                    } else if prepared.storage.packed().is_some() {
                        if unsafe { self.heap.array_scalar(source, index) }.map_err(buffer_fault)?
                            == 0
                        {
                            return Err(Fault::Trap);
                        }
                    } else {
                        unsafe { self.heap.array_ref(source, index) }.map_err(buffer_fault)?;
                    }
                }
            }
        }
        let count = u32::try_from(count).map_err(|_| Fault::ArrayIndexOutOfBounds)?;
        let target = self.allocate_array_storage(prepared.storage, count, false)?;
        if kind != ArrayKind::Unit {
            for start in (0..count as usize).step_by(CHUNK) {
                self.check_cancel()?;
                let len = CHUNK.min(count as usize - start);
                // SAFETY: allocation cannot mutate the source and cancellation
                // checks cannot collect. The fresh target remains private until
                // every slot is initialized, including immediate enum carriers.
                unsafe {
                    self.heap
                        .array_copy(source, start, target, start, len)
                        .map_err(buffer_fault)?;
                }
            }
        }
        Ok(target)
    }
}

impl PreparedBuffer {
    /// # Safety
    /// The verified windows supply live, writable Buffers of the same T.
    /// Only existing slots (including holes) move. The heap checks every
    /// span before committing, with no poll or failure after mutation.
    pub(in crate::vm) unsafe fn move_slots(
        self,
        heap: &mut GcHeap,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<(), Fault> {
        let receiver = refs[0];
        let (first, second) = (tail_index(scalars[0])?, tail_index(scalars[1])?);
        let packed = self.storage.packed().is_some();
        // SAFETY: the receiver and any copy destination satisfy the contract above.
        unsafe {
            match self.operation {
                BufferOperation::Copy => {
                    heap.array_copy(receiver, first, refs[1], second, tail_index(scalars[2])?)
                }
                BufferOperation::Release => heap.array_release(receiver, first, second, packed),
                BufferOperation::Swap => heap.array_swap(receiver, first, second),
                BufferOperation::ShiftLeft => {
                    heap.array_shift_left(receiver, first, second, packed)
                }
                _ => return Err(Fault::InvalidEntry),
            }
        }
        .map_err(buffer_fault)
    }
}

fn buffer_fault(error: GcError) -> Fault {
    match error {
        // Under the sealed contract a vacant managed slot is not a stale
        // actor handle. It is a Script error to read one as an element.
        GcError::InvalidSlot => Fault::Trap,
        error => array_fault(error),
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, definition::DefinitionId},
    };
    use kagari_bytecode::program::{
        CompactProgram,
        contract::{Layout, Shape},
    };
    #[cfg(target_pointer_width = "64")]
    use kagari_exec::layout::{
        EnumLayout, EnumVariantLayout,
        storage::{Domain, PackedEnum},
    };
    use kagari_exec::layout::{StructFieldLayout, StructLayout, storage::ArrayStorage};
    use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

    use crate::{
        code::{
            Published,
            tests::{empty_product, verify},
        },
        heap::GcSlot,
        vm::{RuntimeLimits, Vm},
    };

    use super::{
        ArrayKind,
        BufferOperation::{
            self, Copy, Fill, New, Read, Release, ShiftLeft, ShiftRight, Swap, ToArray, Write,
        },
        Element, Execution, Fault, PreparedBuffer, Registers, Returned,
    };

    fn plain(kind: ArrayKind) -> PreparedBuffer {
        PreparedBuffer {
            operation: New,
            storage: ArrayStorage::plain(kind),
        }
    }

    fn with_buffer(buffer: PreparedBuffer, capacity: u64, run: impl FnOnce(&mut Execution<'_>)) {
        with_vm(empty_product("buffer"), |exec| {
            new_buffer(exec, buffer, capacity);
            run(exec);
        });
    }

    fn with_vm(program: CompactProgram, run: impl FnOnce(&mut Execution<'_>)) {
        let cancel = CancellationToken::default();
        let program = Published::link(verify(program), &cancel).unwrap();
        let mut vm = Vm::dedicated(program.revision, RuntimeLimits::default());
        vm.with_execution([0, 0], &cancel, |exec| {
            exec.scratch.refs.push(GcSlot::NULL);
            exec.scratch.scalars.reserve_for_test(1);
            exec.scratch.scalars.expose(1);
            exec.scratch.scalars[0] = u64::MAX;
            run(exec);
        });
    }

    fn new_buffer(exec: &mut Execution<'_>, buffer: PreparedBuffer, capacity: u64) {
        let Returned::Ref(slot) = call(exec, buffer, New, &[capacity]).unwrap() else {
            panic!("expected a managed Buffer");
        };
        exec.scratch.refs.push(slot);
        assert!(
            matches!(call(exec, buffer, BufferOperation::Capacity, &[]), Ok(Returned::Scalar(n)) if n == capacity)
        );
    }

    fn call(
        exec: &mut Execution<'_>,
        buffer: PreparedBuffer,
        operation: BufferOperation,
        args: &[u64],
    ) -> Result<Returned, Fault> {
        exec.scratch.scalars.reserve_for_test(args.len());
        exec.scratch.scalars.expose(1 + args.len());
        exec.scratch.scalars[1..].copy_from_slice(args);
        exec.buffer_operation(
            PreparedBuffer {
                operation,
                ..buffer
            },
            [1, 1],
        )
    }

    fn split_fill(
        exec: &mut Execution<'_>,
        storage: ArrayStorage,
        start: u64,
        count: u64,
        words: &[u64],
    ) -> Result<(), Fault> {
        let layout = Element::split(&exec.image.code.descriptors.storage_layouts, storage).unwrap();
        assert_eq!(layout.words(), words.len());
        // The component home is separate from the ordinary argument window.
        let mut scalars = vec![u64::MAX, start, count, u64::MAX];
        scalars.extend_from_slice(words);
        let mut registers = Registers {
            refs: &mut exec.scratch.refs,
            scalars: &mut scalars,
        };
        // Model a request arriving just after the caller's entry check.
        let cancel = CancellationToken::default();
        cancel.cancel();
        registers.split_buffer(exec.heap, Fill, layout, [1, 1, 4], &cancel)
    }

    #[test]
    fn fill_checks_the_range_before_encoding_and_commits_only_that_range() {
        let buffer = plain(ArrayKind::I8);
        with_buffer(buffer, 3, |exec| {
            let mut op = |operation, args: &[u64]| call(exec, buffer, operation, args);
            assert!(matches!(op(Fill, &[0, 3, 7]), Ok(Returned::Unit)));
            for n in [u32::MAX as u64, 1 << 32, u64::MAX] {
                for args in [[n, 0, 7], [1, n, 7]] {
                    assert!(matches!(op(Fill, &args), Err(Fault::ArrayIndexOutOfBounds)));
                }
            }
            // 255 is not a sign-extended i8. Only a valid nonempty range examines it.
            for args in [[4, 0, 255], [3, 1, 255], [2, 2, 255]] {
                assert!(matches!(op(Fill, &args), Err(Fault::ArrayIndexOutOfBounds)));
            }
            assert!(matches!(op(Fill, &[3, 0, 255]), Ok(Returned::Unit)));
            assert!(matches!(op(Fill, &[1, 2, 255]), Err(Fault::Trap)));
            for i in 0..3 {
                assert!(matches!(op(Read, &[i]), Ok(Returned::Scalar(7))));
            }
            op(Fill, &[1, 2, u64::MAX]).unwrap();
            assert!(matches!(op(Read, &[0]), Ok(Returned::Scalar(7))));
            for i in 1..3 {
                assert!(matches!(op(Read, &[i]), Ok(Returned::Scalar(u64::MAX))));
            }
        });
    }

    #[test]
    fn packed_shift_validates_the_entire_edit_before_mutation() {
        let buffer = plain(ArrayKind::I8);
        with_buffer(buffer, 3, |exec| {
            let mut op = |operation, args: &[u64]| call(exec, buffer, operation, args);
            op(Write, &[0, 7]).unwrap();
            op(Write, &[1, 9]).unwrap();
            assert!(matches!(op(ShiftRight, &[0, 2, 255]), Err(Fault::Trap)));
            assert!(matches!(
                op(ShiftRight, &[1, 2, 4]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
            assert!(matches!(
                op(ShiftLeft, &[1, u32::MAX as u64]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
            assert!(matches!(
                op(Swap, &[0, 1 << 32]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
            assert!(matches!(op(New, &[u64::MAX]), Err(Fault::ArrayTooLong)));
            for (index, expected) in [7, 9, 0].into_iter().enumerate() {
                assert!(
                    matches!(op(Read, &[index as u64]), Ok(Returned::Scalar(bits)) if bits == expected)
                );
            }
            assert!(matches!(
                op(ToArray, &[4]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
            let Returned::Ref(snapshot) = op(ToArray, &[2]).unwrap() else {
                panic!("expected a packed array");
            };
            let negative = -5_i64 as u64;
            op(ShiftRight, &[0, 2, negative]).unwrap();
            op(Swap, &[1, 2]).unwrap();
            for (index, expected) in [negative, 9, 7].into_iter().enumerate() {
                assert!(
                    matches!(op(Read, &[index as u64]), Ok(Returned::Scalar(bits)) if bits == expected)
                );
            }
            // A vacated ordinary scalar slot still has its original bits.
            op(ShiftLeft, &[0, 2]).unwrap();
            op(Release, &[1, 2]).unwrap();
            assert!(matches!(op(Read, &[2]), Ok(Returned::Scalar(7))));
            // SAFETY: the intervening scalar edits and reads cannot collect.
            // The copy preserves its own length and packed values.
            unsafe {
                assert_eq!(exec.heap.array_len(snapshot).unwrap(), 2);
                assert_eq!(exec.heap.array_scalar(snapshot, 0).unwrap(), 7);
                assert_eq!(exec.heap.array_scalar(snapshot, 1).unwrap(), 9);
            }
        });
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn packed_enum_preserves_holes_across_overlapping_moves_and_copies_the_prefix() {
        let buffer = PreparedBuffer {
            storage: ArrayStorage::from(PackedEnum::new(2, Some((0, Domain::Char))).unwrap()),
            operation: New,
        };
        with_buffer(buffer, 1025, |exec| {
            let none = GcSlot::inline_enum(1, None).unwrap();
            let some = GcSlot::inline_enum(0, Some(char::MAX as u64)).unwrap();
            exec.scratch.refs.push(none);
            call(exec, buffer, Write, &[0]).unwrap();
            let receiver = exec.scratch.refs[1];
            exec.scratch.refs[2] = receiver;
            for shift in 0..10 {
                let count = 1 << shift;
                call(exec, buffer, Copy, &[0, count, count]).unwrap();
            }
            // The hole in the second chunk must fail before array allocation.
            let before = exec.heap.live_bytes();
            assert!(matches!(
                call(exec, buffer, ToArray, &[1025]),
                Err(Fault::Trap)
            ));
            assert_eq!(exec.heap.live_bytes(), before);

            exec.scratch.refs[2] = some;
            call(exec, buffer, ShiftRight, &[1021, 3]).unwrap();
            exec.scratch.refs[2] = GcSlot::inline_enum(0, Some(0xd800)).unwrap();
            assert!(matches!(
                call(exec, buffer, Fill, &[1025, 0]),
                Ok(Returned::Unit)
            ));
            assert!(matches!(
                call(exec, buffer, Fill, &[1025, 1]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
            assert!(matches!(
                call(exec, buffer, Fill, &[1021, 2]),
                Err(Fault::Trap)
            ));
            assert!(matches!(
                call(exec, buffer, ShiftRight, &[1021, 2]),
                Err(Fault::Trap)
            ));
            exec.scratch.refs[2] = receiver;
            call(exec, buffer, Copy, &[1021, 1022, 3]).unwrap();
            let Returned::Ref(snapshot) = call(exec, buffer, ToArray, &[1025]).unwrap() else {
                panic!("expected a managed array");
            };
            // SAFETY: both arrays are live. No collection before these reads.
            unsafe {
                assert_eq!(exec.heap.array_scalar(receiver, 1021).unwrap(), 0x110000);
                for (i, slot) in [some, some, none, none].into_iter().enumerate() {
                    assert_eq!(
                        exec.heap
                            .array_element_ref(snapshot, 1021 + i, buffer.storage.packed())
                            .unwrap(),
                        slot
                    );
                }
            }
            call(exec, buffer, ShiftLeft, &[1021, 3]).unwrap();
            assert!(matches!(
                call(exec, buffer, Read, &[1024]),
                Err(Fault::Trap)
            ));
            assert!(matches!(call(exec, buffer, Read, &[1021]), Ok(Returned::Ref(v)) if v == some));
            assert!(matches!(
                call(exec, buffer, Release, &[1021, 5]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
            assert!(matches!(call(exec, buffer, Read, &[1021]), Ok(Returned::Ref(v)) if v == some));
            call(exec, buffer, Release, &[1021, 2]).unwrap();
            for index in [1021, 1022] {
                assert!(matches!(
                    call(exec, buffer, Read, &[index]),
                    Err(Fault::Trap)
                ));
            }
            assert!(matches!(call(exec, buffer, Read, &[1023]), Ok(Returned::Ref(v)) if v == none));
            exec.scratch.refs[2] = some;
            call(exec, buffer, Fill, &[1022, 2]).unwrap();
            for index in [1022, 1023] {
                assert!(
                    matches!(call(exec, buffer, Read, &[index]), Ok(Returned::Ref(v)) if v == some)
                );
            }
            assert!(matches!(
                call(exec, buffer, Read, &[1021]),
                Err(Fault::Trap)
            ));
        });
    }

    #[test]
    fn reference_fill_keeps_the_shared_edge_on_the_second_card() {
        let buffer = plain(ArrayKind::Ref);
        with_buffer(buffer, 65, |exec| {
            // SAFETY: promote the receiver with its complete root set.
            unsafe { exec.heap.collect(&exec.scratch.refs) }.unwrap();
            exec.heap.set_young_budget(1);
            let child = exec.heap.alloc_leaf(0, &[17]).unwrap();
            exec.scratch.refs.push(child);
            call(exec, buffer, Fill, &[63, 2]).unwrap();
            exec.scratch.refs.truncate(2);
            assert!(matches!(call(exec, buffer, Read, &[63]), Ok(Returned::Ref(v)) if v == child));
            call(exec, buffer, Release, &[63, 1]).unwrap();
            let before = exec.heap.live_bytes();
            assert!(exec.heap.collection_due());
            // SAFETY: the only path to the young child is now slot 64.
            unsafe { exec.poll_heap(0) }.unwrap();
            assert_eq!(exec.heap.live_bytes(), before);
            assert!(matches!(call(exec, buffer, Read, &[64]), Ok(Returned::Ref(v)) if v == child));
            assert!(matches!(call(exec, buffer, Read, &[63]), Err(Fault::Trap)));
        });
    }

    #[test]
    fn managed_shift_and_swap_move_holes_and_retire_only_vacated_edges() {
        let buffer = plain(ArrayKind::Ref);
        with_buffer(buffer, 4, |exec| {
            let first = exec.heap.alloc_leaf(0, &[17]).unwrap();
            let second = exec.heap.alloc_leaf(0, &[23]).unwrap();
            exec.scratch.refs.push(first);
            call(exec, buffer, Write, &[0]).unwrap();
            exec.scratch.refs[2] = second;
            call(exec, buffer, ShiftRight, &[0, 1]).unwrap();
            exec.scratch.refs[2] = exec.scratch.refs[1];
            call(exec, buffer, Copy, &[1, 2, 1]).unwrap();
            exec.scratch.refs.truncate(2);
            call(exec, buffer, Swap, &[2, 3]).unwrap();
            call(exec, buffer, Swap, &[3, 3]).unwrap();
            assert!(matches!(call(exec, buffer, Read, &[2]), Err(Fault::Trap)));
            assert!(matches!(
                call(exec, buffer, ToArray, &[4]),
                Err(Fault::Trap)
            ));
            assert!(matches!(
                call(exec, buffer, ToArray, &[2]),
                Ok(Returned::Ref(_))
            ));
            assert!(
                matches!(call(exec, buffer, Read, &[3]), Ok(Returned::Ref(edge)) if edge == first)
            );
            call(exec, buffer, Release, &[3, 1]).unwrap();
            call(exec, buffer, ShiftLeft, &[0, 1]).unwrap();
            // SAFETY: only the receiver remains rooted. Inspect both objects
            // before the collector reclaims the displaced one.
            unsafe {
                exec.heap
                    .collect_with_weak(&exec.scratch.refs, |marked| {
                        assert!(marked.is_marked(first));
                        assert!(!marked.is_marked(second));
                    })
                    .unwrap();
            }
            assert!(
                matches!(call(exec, buffer, Read, &[0]), Ok(Returned::Ref(edge)) if edge == first)
            );
            assert!(matches!(call(exec, buffer, Read, &[1]), Err(Fault::Trap)));
            call(exec, buffer, ShiftLeft, &[0, 0]).unwrap();
            // SAFETY: the now-empty buffer is still rooted and must retain no edges.
            unsafe {
                exec.heap
                    .collect_with_weak(&exec.scratch.refs, |marked| {
                        assert!(!marked.is_marked(first));
                    })
                    .unwrap();
            }
        });
    }

    fn product_program() -> (CompactProgram, [Ty; 3]) {
        let mut program = empty_product("buffer");
        let module = &mut program.modules[0];
        let owner = DefinitionId::root(module.identity.clone()).unwrap();
        let mut declare = |name, field: Option<BuiltinType>| {
            let declaration = owner.child(DefinitionKind::Struct, name, 0).unwrap();
            let fields = field
                .map(|ty| StructFieldLayout {
                    declaration: declaration.child(DefinitionKind::Field, "bits", 0).unwrap(),
                    name: "bits".into(),
                    ty: Ty::builtin(ty),
                    mutable: false,
                    visibility: Visibility::Private,
                })
                .into_iter()
                .collect();
            let layout = StructLayout {
                is_value: true,
                declaration,
                arguments: vec![],
                fields,
            };
            let ty = layout.application();
            module.layouts.push(Layout {
                access: Visibility::Private,
                shape: Shape::Structure(layout),
            });
            ty
        };
        let empty = declare("Empty", None);
        let impossible = declare("Impossible", Some(BuiltinType::Never));
        let id = declare("Id", Some(BuiltinType::U64));
        (program, [impossible, empty, id])
    }

    #[test]
    fn split_and_boxed_product_fill_preserve_neighboring_holes_even_at_zero_stride() {
        let (program, [_, empty, id]) = product_program();
        with_vm(program, |exec| {
            for (ty, words) in [(empty, &[][..]), (id, &[42][..])] {
                let storage = exec.image.code.descriptors.storage_layouts.array(&ty);
                let buffer = PreparedBuffer {
                    storage,
                    operation: New,
                };
                new_buffer(exec, buffer, 10);
                // SAFETY: the declared product has exactly these scalar fields and no edges.
                let child = unsafe {
                    exec.heap
                        .alloc_struct(exec.native_descriptors().epoch(), &[], words)
                }
                .unwrap();
                exec.scratch.refs.push(child);
                let before = exec.heap.live_bytes();
                call(exec, buffer, Fill, &[7, 2]).unwrap();
                let replacement = vec![u64::MAX; words.len()];
                split_fill(exec, storage, 8, 2, &replacement).unwrap();
                assert_eq!(exec.heap.live_bytes(), before);
                assert!(matches!(call(exec, buffer, Read, &[6]), Err(Fault::Trap)));
                for i in 7..10 {
                    let Returned::Ref(value) = call(exec, buffer, Read, &[i]).unwrap() else {
                        panic!("expected occupied product");
                    };
                    let expected = if i == 7 { words } else { &replacement };
                    // SAFETY: inspect the freshly boxed product before the next poll.
                    assert_eq!(unsafe { exec.heap.scalars(value) }.unwrap(), expected);
                }
                exec.scratch.refs.truncate(1);
            }
        });
    }

    #[test]
    fn product_prefix_checks_vacancy_before_boxing_or_copying() {
        let (program, [impossible, empty, id]) = product_program();
        with_vm(program, |exec| {
            assert!(matches!(
                call(exec, plain(ArrayKind::Never), New, &[1]),
                Err(Fault::Trap)
            ));
            let controls: [(Ty, &[&[u64]]); 3] = [
                (impossible, &[]),
                (empty, &[&[]]),
                (id, &[&[0], &[u64::MAX]]),
            ];
            for (ty, values) in controls {
                let storage = exec.image.code.descriptors.storage_layouts.array(&ty);
                let buffer = PreparedBuffer {
                    storage,
                    operation: New,
                };
                let hole = values.len() as u64;
                new_buffer(exec, buffer, hole + 1);
                exec.scratch.refs.push(GcSlot::NULL);
                for (index, words) in values.iter().enumerate() {
                    // SAFETY: these admitted scalar products have no edges.
                    exec.scratch.refs[2] = unsafe {
                        exec.heap
                            .alloc_struct(exec.native_descriptors().epoch(), &[], words)
                    }
                    .unwrap();
                    call(exec, buffer, Write, &[index as u64]).unwrap();
                }
                let before = exec.heap.live_bytes();
                assert!(matches!(
                    call(exec, buffer, Read, &[hole]),
                    Err(Fault::Trap)
                ));
                assert!(matches!(
                    call(exec, buffer, Read, &[hole + 1]),
                    Err(Fault::ArrayIndexOutOfBounds)
                ));
                assert!(matches!(
                    call(exec, buffer, ToArray, &[hole + 1]),
                    Err(Fault::Trap)
                ));
                assert_eq!(exec.heap.live_bytes(), before);
                let Returned::Ref(array) = call(exec, buffer, ToArray, &[hole]).unwrap() else {
                    panic!("complete prefix")
                };
                exec.scratch.refs[2] = array;
                for (index, expected) in values.iter().enumerate() {
                    let Returned::Ref(child) = call(exec, buffer, Read, &[index as u64]).unwrap()
                    else {
                        panic!("occupied product")
                    };
                    // SAFETY: the new child is live until the next poll. The
                    // snapshot is rooted even after releasing the original.
                    assert_eq!(unsafe { exec.heap.scalars(child) }.unwrap(), *expected);
                    call(exec, buffer, Release, &[index as u64, 1]).unwrap();
                    assert!(matches!(
                        call(exec, buffer, Read, &[index as u64]),
                        Err(Fault::Trap)
                    ));
                    let plan = exec
                        .image
                        .code
                        .descriptors
                        .storage_layouts
                        .product(storage)
                        .unwrap();
                    let mut actual = vec![0; expected.len()];
                    unsafe { exec.heap.array_product(array, index, plan, &mut actual) }.unwrap();
                    assert_eq!(actual, *expected);
                }
                exec.scratch.refs.truncate(1);
            }
        });
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn wide_fill_uses_the_same_tail_for_boxed_and_split_inputs() {
        let mut program = empty_product("buffer");
        let module = &mut program.modules[0];
        let owner = DefinitionId::root(module.identity.clone()).unwrap();
        let choice = owner.child(DefinitionKind::Enum, "Choice", 0).unwrap();
        let layout = EnumLayout {
            declaration: choice.clone(),
            arguments: vec![],
            variants: vec![EnumVariantLayout {
                shape: Default::default(),
                declaration: choice.child(DefinitionKind::Variant, "Data", 0).unwrap(),
                payload: vec![Ty::builtin(BuiltinType::U64)],
            }],
        };
        let ty = layout.application();
        module.layouts.push(Layout {
            access: Visibility::Private,
            shape: Shape::Enumeration {
                layout,
                units: vec![false],
            },
        });
        with_vm(program, |exec| {
            let storage = exec.image.code.descriptors.storage_layouts.array(&ty);
            let buffer = PreparedBuffer {
                storage,
                operation: New,
            };
            new_buffer(exec, buffer, 4);
            let pair = [0, u64::MAX];
            let child = exec.box_array_pair(storage.wide().unwrap(), pair).unwrap();
            exec.scratch.refs.push(child);
            call(exec, buffer, Fill, &[1, 2]).unwrap();
            let invalid = [256, 0];
            split_fill(exec, storage, 4, 0, &invalid).unwrap();
            for (start, count) in [(4, 1), (5, 0), (0, 1 << 32), (u64::MAX, 0)] {
                assert!(matches!(
                    split_fill(exec, storage, start, count, &invalid),
                    Err(Fault::ArrayIndexOutOfBounds)
                ));
            }
            assert!(matches!(
                split_fill(exec, storage, 1, 2, &invalid),
                Err(Fault::Trap)
            ));
            split_fill(exec, storage, 2, 2, &[0, 0]).unwrap();
            assert!(matches!(call(exec, buffer, Read, &[0]), Err(Fault::Trap)));
            let slot = exec.scratch.refs[1];
            // SAFETY: the receiver remains rooted with the linked Wide layout.
            unsafe {
                assert_eq!(exec.heap.array_wide(slot, 1).unwrap(), pair);
                for i in 2..4 {
                    assert_eq!(exec.heap.array_wide(slot, i).unwrap(), [0, 0]);
                }
            }
        });
    }

    #[test]
    fn unit_reads_check_bounds_without_returning_a_scalar_register() {
        let buffer = plain(ArrayKind::Unit);
        with_buffer(buffer, u32::MAX as u64, |exec| {
            let last = u32::MAX as u64 - 1;
            assert!(matches!(
                call(exec, buffer, Fill, &[last, 1, 1]),
                Err(Fault::Trap)
            ));
            assert!(matches!(
                call(exec, buffer, Fill, &[last, 1, 0]),
                Ok(Returned::Unit)
            ));
            call(exec, buffer, BufferOperation::ShiftRight, &[last, 0, 0]).unwrap();
            assert!(matches!(
                call(exec, buffer, BufferOperation::Read, &[last]),
                Ok(Returned::Unit)
            ));
            assert!(matches!(
                call(exec, buffer, BufferOperation::ShiftLeft, &[last, 1]),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
        });
    }
}
