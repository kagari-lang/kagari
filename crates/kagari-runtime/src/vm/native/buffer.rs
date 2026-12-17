//! Sealed Alloc Buffer primitives. The caller supplies a verified live argument
//! window and must publish the returned carrier before another safepoint.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{ResultSlot, read::PreparedInstruction};
use kagari_exec::{declarations::native::BufferMethod as BufferOperation, heap::ArrayKind};

use crate::{
    heap::{GcError, GcHeap, GcSlot, arrays::ArrayValue},
    native::{
        array::PreparedBuffer,
        binding::{NativeInvoker, PreparedNativeCall},
    },
    vm::{
        Execution, Fault, Returned,
        arrays::{array_fault, tail_index},
        check_execution_cancel,
        group::GroupValue,
        scratch::Registers,
    },
};

impl Registers<'_> {
    /// The grouped site keeps its receiver in the outgoing root bank.
    /// Publish both words to the frame even when a machine caller also
    /// consumes them through its disjoint return area.
    #[inline]
    pub(in crate::vm) fn group_buffer(
        &mut self,
        heap: &mut GcHeap,
        linked: &PreparedNativeCall,
        instruction: &PreparedInstruction,
        locals: usize,
        cancel: &CancellationToken,
    ) -> Result<Returned, Fault> {
        let NativeInvoker::Buffer(buffer) = &linked.invoker else {
            return Err(Fault::InvalidEntry);
        };
        if buffer.storage.physical() != ArrayKind::Wide {
            return Err(Fault::InvalidEntry);
        }
        check_execution_cancel(cancel)?;
        let receiver = self.refs[instruction.a() as usize];
        let scalars = &self.scalars[instruction.b() as usize..];
        // SAFETY: only a verified grouped site supplies this window. The
        // active adapter has the same element layout and cannot reenter.
        let value = unsafe { buffer.transfer_group(heap, receiver, scalars) };
        self.refs[locals..].fill(GcSlot::NULL);
        match (instruction.direct_result(), value?) {
            (Some(ResultSlot::Scalar(dst)), Some(pair)) => {
                let start = dst as usize;
                self.scalars[start..start + 2].copy_from_slice(&pair);
                // Preserve the logical reference result's exit poll. A
                // destructive transfer must not poll after committing.
                check_execution_cancel(cancel)?;
                Ok(Returned::Group(GroupValue::Pair(pair)))
            }
            (Some(ResultSlot::Unit), None) => Ok(Returned::Unit),
            _ => Err(Fault::InvalidEntry),
        }
    }

    /// The active image selected this sealed operation. A successful
    /// transfer cannot grow the banks, collect, suspend or call script.
    #[inline]
    pub(in crate::vm) fn try_native(
        &mut self,
        heap: &mut GcHeap,
        linked: &PreparedNativeCall,
        instruction: &PreparedInstruction,
        locals: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Fault> {
        let NativeInvoker::Buffer(buffer) = &linked.invoker else {
            return Ok(false);
        };
        if !buffer.is_transfer() {
            return Ok(false);
        }
        check_execution_cancel(cancel)?;
        // SAFETY: the caller's verified outgoing windows and current adapter
        // agree on types and positions. Retire even on a failed transfer.
        let value = unsafe {
            buffer.transfer(
                heap,
                &self.refs[instruction.a() as usize..],
                &self.scalars[instruction.b() as usize..],
            )
        };
        self.refs[locals..].fill(GcSlot::NULL);
        let result = instruction.direct_result().expect("verified Native result");
        self.publish_native_return(result, value?, cancel)?;
        Ok(true)
    }
}

impl PreparedBuffer {
    /// # Safety
    /// The caller roots a live wide Buffer. A write or insertion supplies
    /// an admitted ordinal and payload after the ordinary scalar arguments.
    #[inline]
    unsafe fn transfer_group(
        self,
        heap: &mut GcHeap,
        receiver: GcSlot,
        scalars: &[u64],
    ) -> Result<Option<[u64; 2]>, Fault> {
        let at = tail_index(scalars[0])?;
        let (count, offset) = match self.operation {
            BufferOperation::Read => {
                return unsafe { heap.array_wide(receiver, at) }
                    .map(Some)
                    .map_err(buffer_fault);
            }
            BufferOperation::Write => (0, 1),
            BufferOperation::ShiftRight => (tail_index(scalars[1])?, 2),
            _ => return Err(Fault::InvalidEntry),
        };
        let value =
            ArrayValue::wide([scalars[offset], scalars[offset + 1]]).map_err(buffer_fault)?;
        // The heap validates the complete span before moving even one slot.
        unsafe { heap.array_shift_right(receiver, at, count, value) }.map_err(buffer_fault)?;
        Ok(None)
    }

    /// Only reads requiring a managed conversion and writes that need
    /// Host retention checks or a split need access to the full execution.
    #[inline]
    fn is_transfer(self) -> bool {
        match self.operation {
            BufferOperation::Capacity => true,
            BufferOperation::Read => self.storage.physical() != ArrayKind::Wide,
            BufferOperation::Write => {
                !matches!(self.storage.physical(), ArrayKind::Ref | ArrayKind::Wide)
            }
            _ => false,
        }
    }

    /// # Safety
    /// The caller borrows this linked transfer's initialized windows and
    /// roots all operands until the checked operation completes.
    #[inline]
    unsafe fn transfer(
        self,
        heap: &mut GcHeap,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<Returned, Fault> {
        let receiver = refs[0];
        if self.operation == BufferOperation::Capacity {
            return Ok(Returned::Scalar(unsafe { heap.array_len(receiver) }? as u64));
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
        // Only scalar and packed slots can be written without retaining
        // a graph. Use the same initializer as an insertion at count zero.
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
                    .allocate_array_storage(prepared.storage.physical(), count)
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
                let value = if kind == ArrayKind::Ref {
                    let child = self.scratch.refs[refs + 1];
                    // Only physical edges can retain a Host capability.
                    if prepared.storage.physical() == ArrayKind::Ref {
                        // Transparent Host fields are forbidden, and opaque owners
                        // may hide scoped capabilities. Inspect only the incoming graph.
                        self.reject_host_storage(&[child])?;
                        self.check_parkable(&[child], false)?;
                    }
                    self.array_ref_input(child, prepared.storage, buffer_fault)?
                } else {
                    ArrayValue::Scalar(self.scratch.scalars[scalars + value_offset])
                };
                // SAFETY: both operands remain rooted. The heap checks the
                // whole span and the incoming encoding before moving any slot.
                unsafe { self.heap.array_shift_right(receiver(), start, count, value) }
            }
            BufferOperation::Copy
            | BufferOperation::Release
            | BufferOperation::Swap
            | BufferOperation::ShiftLeft => {
                // SAFETY: the linked argument window roots the Buffers of T.
                return unsafe {
                    prepared.move_slots(
                        self.heap,
                        &self.scratch.refs[refs..],
                        &self.scratch.scalars[scalars..],
                    )
                }
                .map(|()| Returned::Unit);
            }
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
                    if prepared.storage.physical() == ArrayKind::Wide {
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
        let target = self.allocate_array_storage(prepared.storage.physical(), count)?;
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
    use kagari_base::cancellation::CancellationToken;
    use kagari_exec::layout::storage::ArrayStorage;
    #[cfg(target_pointer_width = "64")]
    use kagari_exec::layout::storage::{Domain, PackedEnum};

    use crate::{
        code::{
            StagedProgram,
            tests::{empty_product, verify},
        },
        heap::GcSlot,
        vm::{RuntimeLimits, Vm},
    };

    use super::{
        ArrayKind,
        BufferOperation::{
            self, Copy, New, Read, Release, ShiftLeft, ShiftRight, Swap, ToArray, Write,
        },
        Execution, Fault, PreparedBuffer, Returned,
    };

    fn plain(kind: ArrayKind) -> PreparedBuffer {
        PreparedBuffer {
            operation: New,
            storage: ArrayStorage::plain(kind),
        }
    }

    fn with_buffer(buffer: PreparedBuffer, capacity: u64, run: impl FnOnce(&mut Execution<'_>)) {
        let cancel = CancellationToken::default();
        let program = StagedProgram::link(verify(empty_product("buffer")), &cancel).unwrap();
        let mut vm = Vm::dedicated(program.image, RuntimeLimits::default());
        vm.with_execution([0, 0], &cancel, |exec| {
            exec.scratch.refs.push(GcSlot::NULL);
            exec.scratch.scalars.reserve_for_test(1);
            exec.scratch.scalars.expose(1);
            exec.scratch.scalars[0] = u64::MAX;
            let Returned::Ref(slot) = call(exec, buffer, BufferOperation::New, &[capacity]).unwrap() else {
                panic!("expected a managed Buffer");
            };
            exec.scratch.refs.push(slot);
            assert!(matches!(call(exec, buffer, BufferOperation::Capacity, &[]), Ok(Returned::Scalar(n)) if n == capacity));
            run(exec);
        });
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

    #[test]
    fn unit_reads_check_bounds_without_returning_a_scalar_register() {
        let buffer = plain(ArrayKind::Unit);
        with_buffer(buffer, u32::MAX as u64, |exec| {
            let last = u32::MAX as u64 - 1;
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
