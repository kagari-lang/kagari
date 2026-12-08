use kagari_bytecode::compact::{program::SlotBank, word::Opcode};

use crate::kernel::heap::{GcError, repeat::RepeatValue};

use super::{CallFrame, Execution, Fault, aggregate::TailAllocation, poll_heap};

impl Execution<'_> {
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
            self.heap
                .repeat_array(value, count, |heap, upcoming_bytes| {
                    poll_heap(heap, &self.scratch.refs, self.cancel, upcoming_bytes)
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

    pub(super) fn array_access(
        &mut self,
        frame: CallFrame,
        opcode: Opcode,
        array: u32,
        index: u32,
        value: u32,
    ) -> Result<(), Fault> {
        let refs = frame.ref_base as usize;
        let scalars = frame.scalar_base as usize;
        let array = self.scratch.refs[refs + array as usize];
        // Signed scalars are sign-extended. A negative index therefore cannot
        // fit any u32-length tail, even on a 64-bit target.
        let bits = self.scratch.scalars[scalars + index as usize];
        let index = u32::try_from(bits).map_err(|_| Fault::ArrayIndexOutOfBounds)? as usize;
        // SAFETY: the exact array and element types were independently verified;
        // active bank slots are live. Nothing collects or reenters during access.
        match opcode {
            Opcode::ArrayGetRef => {
                let edge = unsafe { self.heap.refs(array) }?
                    .get(index)
                    .copied()
                    .ok_or(Fault::ArrayIndexOutOfBounds)?;
                self.scratch.refs[refs + value as usize] = edge;
            }
            Opcode::ArrayGetScalar => {
                let bits = unsafe { self.heap.scalars(array) }?
                    .get(index)
                    .copied()
                    .ok_or(Fault::ArrayIndexOutOfBounds)?;
                self.scratch.scalars[scalars + value as usize] = bits;
            }
            Opcode::ArraySetRef => {
                let edge = self.scratch.refs[refs + value as usize];
                self.reject_host_storage(&[edge])?;
                unsafe { self.heap.set_ref(array, index, edge) }.map_err(store_fault)?;
            }
            Opcode::ArraySetScalar => {
                let bits = self.scratch.scalars[scalars + value as usize];
                unsafe { self.heap.set_scalar(array, index, bits) }.map_err(store_fault)?;
            }
            _ => unreachable!("linked array access"),
        }
        Ok(())
    }
}

fn store_fault(error: GcError) -> Fault {
    match error {
        GcError::InvalidIndex => Fault::ArrayIndexOutOfBounds,
        error => Fault::Heap(error),
    }
}
