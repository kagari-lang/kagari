//! Sealed Alloc Buffer primitives. The caller supplies a verified live argument
//! window and must publish the returned carrier before another safepoint.

use kagari_exec::{declarations::native::BufferMethod as BufferOperation, heap::ArrayKind};

use crate::{
    heap::{GcError, GcHeap, GcSlot, arrays::ArrayValue},
    native::array::PreparedBuffer,
    vm::{
        Execution, Fault, Returned,
        arrays::{array_fault, tail_index},
        poll_heap,
    },
};

impl Execution<'_> {
    pub(super) fn buffer_operation(
        &mut self,
        prepared: PreparedBuffer,
        [refs, scalars]: [usize; 2],
    ) -> Result<Returned, Fault> {
        let kind = prepared.kind;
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
                return self.allocate_buffer(kind, count).map(Returned::Ref);
            }
            BufferOperation::ToArray => {
                return self
                    .buffer_prefix(kind, receiver(), index(0)?)
                    .map(Returned::Ref);
            }
            BufferOperation::Capacity => {
                // SAFETY: the linked receiver is a rooted Buffer in this actor.
                let len = unsafe { self.heap.array_len(receiver()) }?;
                return Ok(Returned::Scalar(len as u64));
            }
            BufferOperation::Read => {
                let at = index(0)?;
                // SAFETY: linking fixes the element bank. The receiver retains
                // the edge until the caller publishes it without a safepoint.
                return match kind {
                    ArrayKind::Ref => unsafe { self.heap.array_ref(receiver(), at) }
                        .map(Returned::Ref)
                        .map_err(buffer_fault),
                    _ => {
                        let bits = unsafe { self.heap.array_scalar(receiver(), at) }
                            .map_err(buffer_fault)?;
                        Ok(if kind == ArrayKind::Unit {
                            Returned::Unit
                        } else {
                            Returned::Scalar(bits)
                        })
                    }
                };
            }
            op @ (BufferOperation::Write | BufferOperation::ShiftRight) => {
                let start = index(0)?;
                let (count, value_offset) = match op {
                    BufferOperation::Write => (0, 1),
                    _ => (index(1)?, 2),
                };
                let value = if kind == ArrayKind::Ref {
                    let child = self.scratch.refs[refs + 1];
                    // Transparent Host fields are forbidden, and opaque owners
                    // may hide scoped capabilities. Inspect only the incoming graph.
                    self.reject_host_storage(&[child])?;
                    self.check_parkable(&[child], false)?;
                    ArrayValue::Ref(child)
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

    fn allocate_buffer(&mut self, kind: ArrayKind, count: u32) -> Result<GcSlot, Fault> {
        self.heap
            .alloc_array(kind, count, |heap, bytes| {
                // SAFETY: the complete outgoing window is live until publication.
                unsafe { poll_heap(heap, &self.scratch.refs, bytes) }
            })
            .map_err(|error| match error {
                Fault::Heap(GcError::LayoutOverflow) => Fault::ArrayTooLong,
                error => error,
            })
    }

    fn buffer_prefix(
        &mut self,
        kind: ArrayKind,
        source: GcSlot,
        count: usize,
    ) -> Result<GcSlot, Fault> {
        // SAFETY: the receiver is a linked Buffer<T> rooted in the argument bank.
        let capacity = unsafe { self.heap.array_len(source) }?;
        if count > capacity {
            return Err(Fault::ArrayIndexOutOfBounds);
        }
        const CHUNK: usize = 1024;
        if kind == ArrayKind::Ref {
            for start in (0..count).step_by(CHUNK) {
                self.check_cancel()?;
                for index in start..start.saturating_add(CHUNK).min(count) {
                    // SAFETY: the receiver owns these edges. Check every slot before
                    // allocating, since ordinary arrays cannot expose a vacancy.
                    unsafe { self.heap.array_ref(source, index) }.map_err(buffer_fault)?;
                }
            }
        }
        let count = u32::try_from(count).map_err(|_| Fault::ArrayIndexOutOfBounds)?;
        let target = self.allocate_buffer(kind, count)?;
        if kind != ArrayKind::Unit {
            for start in (0..count as usize).step_by(CHUNK) {
                self.check_cancel()?;
                let len = CHUNK.min(count as usize - start);
                // SAFETY: this private Buffer has the exact source layout. The
                // allocation poll cannot mutate the source. There is no further
                // safepoint before publishing the fully initialized array.
                unsafe { self.heap.array_copy(source, start, target, start, len) }
                    .map_err(buffer_fault)?;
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
        // SAFETY: the receiver and any copy destination satisfy the contract above.
        unsafe {
            match self.operation {
                BufferOperation::Copy => {
                    heap.array_copy(receiver, first, refs[1], second, tail_index(scalars[2])?)
                }
                BufferOperation::Release => heap.array_release(receiver, first, second),
                BufferOperation::Swap => heap.array_swap(receiver, first, second),
                BufferOperation::ShiftLeft => heap.array_shift_left(receiver, first, second),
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

    fn with_buffer(kind: ArrayKind, capacity: u64, run: impl FnOnce(&mut Execution<'_>)) {
        let cancel = CancellationToken::default();
        let program = StagedProgram::link(verify(empty_product("buffer")), &cancel).unwrap();
        let mut vm = Vm::dedicated(program.image, RuntimeLimits::default());
        vm.with_execution([0, 0], &cancel, |exec| {
            exec.scratch.refs.push(GcSlot::NULL);
            exec.scratch.scalars.reserve_for_test(1);
            exec.scratch.scalars.expose(1);
            exec.scratch.scalars[0] = u64::MAX;
            let Returned::Ref(slot) = call(exec, kind, BufferOperation::New, &[capacity]).unwrap() else {
                panic!("expected a managed Buffer");
            };
            exec.scratch.refs.push(slot);
            assert!(matches!(call(exec, kind, BufferOperation::Capacity, &[]), Ok(Returned::Scalar(n)) if n == capacity));
            run(exec);
        });
    }

    fn call(
        exec: &mut Execution<'_>,
        kind: ArrayKind,
        operation: BufferOperation,
        args: &[u64],
    ) -> Result<Returned, Fault> {
        exec.scratch.scalars.reserve_for_test(args.len());
        exec.scratch.scalars.expose(1 + args.len());
        exec.scratch.scalars[1..].copy_from_slice(args);
        exec.buffer_operation(PreparedBuffer { operation, kind }, [1, 1])
    }

    #[test]
    fn packed_shift_validates_the_entire_edit_before_mutation() {
        with_buffer(ArrayKind::I8, 3, |exec| {
            let mut op = |operation, args: &[u64]| call(exec, ArrayKind::I8, operation, args);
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
            // SAFETY: the intervening scalar edits and reads cannot collect.
            // The copy preserves its own length and packed values.
            unsafe {
                assert_eq!(exec.heap.array_len(snapshot).unwrap(), 2);
                assert_eq!(exec.heap.array_scalar(snapshot, 0).unwrap(), 7);
                assert_eq!(exec.heap.array_scalar(snapshot, 1).unwrap(), 9);
            }
        });
    }

    #[test]
    fn managed_shift_and_swap_move_holes_and_retire_only_vacated_edges() {
        with_buffer(ArrayKind::Ref, 4, |exec| {
            let kind = ArrayKind::Ref;
            let first = exec.heap.alloc_leaf(0, &[17]).unwrap();
            let second = exec.heap.alloc_leaf(0, &[23]).unwrap();
            exec.scratch.refs.push(first);
            call(exec, kind, Write, &[0]).unwrap();
            exec.scratch.refs[2] = second;
            call(exec, kind, ShiftRight, &[0, 1]).unwrap();
            exec.scratch.refs[2] = exec.scratch.refs[1];
            call(exec, kind, Copy, &[1, 2, 1]).unwrap();
            exec.scratch.refs.truncate(2);
            call(exec, kind, Swap, &[2, 3]).unwrap();
            call(exec, kind, Swap, &[3, 3]).unwrap();
            assert!(matches!(call(exec, kind, Read, &[2]), Err(Fault::Trap)));
            assert!(matches!(call(exec, kind, ToArray, &[4]), Err(Fault::Trap)));
            assert!(matches!(
                call(exec, kind, ToArray, &[2]),
                Ok(Returned::Ref(_))
            ));
            assert!(
                matches!(call(exec, kind, Read, &[3]), Ok(Returned::Ref(edge)) if edge == first)
            );
            call(exec, kind, Release, &[3, 1]).unwrap();
            call(exec, kind, ShiftLeft, &[0, 1]).unwrap();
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
                matches!(call(exec, kind, Read, &[0]), Ok(Returned::Ref(edge)) if edge == first)
            );
            assert!(matches!(call(exec, kind, Read, &[1]), Err(Fault::Trap)));
            call(exec, kind, ShiftLeft, &[0, 0]).unwrap();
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
        with_buffer(ArrayKind::Unit, u32::MAX as u64, |exec| {
            let last = u32::MAX as u64 - 1;
            call(
                exec,
                ArrayKind::Unit,
                BufferOperation::ShiftRight,
                &[last, 0, 0],
            )
            .unwrap();
            assert!(matches!(
                call(exec, ArrayKind::Unit, BufferOperation::Read, &[last]),
                Ok(Returned::Unit)
            ));
            assert!(matches!(
                call(
                    exec,
                    ArrayKind::Unit,
                    BufferOperation::ShiftLeft,
                    &[last, 1]
                ),
                Err(Fault::ArrayIndexOutOfBounds)
            ));
        });
    }
}
