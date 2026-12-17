//! Materialize a scalar-only field at a managed boundary.

use kagari_bytecode::{
    verify::layout::{StoredField, StructStorage},
    word::{Opcode, read::PreparedInstruction},
};
use kagari_exec::{
    abi::representation::SlotBank,
    layout::transport::{GroupLayout, WideEnum},
};

use super::{Registers, check_field_tag};
use crate::{
    code::aggregate::FieldTag,
    heap::{GcError, GcHeap, GcSlot},
    vm::{CallFrame, Execution, Fault, aggregate::value::Components},
};

impl Registers<'_> {
    pub(in crate::vm) fn wide_field(
        &mut self,
        heap: &mut GcHeap,
        inst: &PreparedInstruction,
        home: u32,
        offset: u16,
    ) -> Result<(), Fault> {
        let receiver = self.refs[inst.a() as usize];
        let offset = usize::from(offset);
        let first = home as usize;
        let pair = &mut self.scalars[first..first + 2];
        // SAFETY: typed ingress and verification prove a live exact
        // receiver and a mutable field on writes. Copy without a poll.
        unsafe {
            if inst.opcode() == Opcode::GetStructFieldRef {
                let tail = heap.scalars(receiver)?;
                pair.copy_from_slice(
                    tail.get(offset..offset + 2)
                        .ok_or(Fault::InvalidAggregateLayout)?,
                );
            } else {
                heap.set_scalars(receiver, offset, pair)?;
            }
        }
        Ok(())
    }
}

impl Execution<'_> {
    /// The original window stays rooted through the poll and every
    /// conversion. Non-collecting allocation copies the completed tails.
    pub(in crate::vm) fn construct_mapped(
        &mut self,
        frame: CallFrame,
        bases: [u32; 2],
        epoch: u64,
        storage: &StructStorage,
    ) -> Result<GcSlot, Fault> {
        self.poll_tail(storage.counts)?;
        let mut roots = Vec::new();
        let mut scalars = Vec::new();
        roots
            .try_reserve_exact(storage.counts[0])
            .and_then(|()| scalars.try_reserve_exact(storage.counts[1]))
            .map_err(|_| Fault::AllocationFailure)?;
        let start = frame.ref_base as usize + bases[0] as usize;
        let mut root = start;
        let mut scalar = frame.scalar_base as usize + bases[1] as usize;
        for field in &storage.fields {
            match *field {
                StoredField::Bank(SlotBank::Scalar, _) => {
                    scalars.push(self.scratch.scalars[scalar]);
                    scalar += 1;
                }
                StoredField::Bank(SlotBank::Ref, _) => {
                    roots.push(self.scratch.refs[root]);
                    root += 1;
                }
                StoredField::Wide { layout, .. } => {
                    let words =
                        self.components(GroupLayout::Enum(layout), self.scratch.refs[root])?;
                    scalars.extend_from_slice(words.words.as_slice());
                    root += 1;
                }
            }
        }
        self.reject_host_storage(&self.scratch.refs[start..root])?;
        // SAFETY: declaration order supplies the checked physical fields.
        // The published window still roots every remaining reference.
        Ok(unsafe { self.heap.alloc_struct(epoch, &roots, &scalars) }?)
    }

    /// Copy and validate the complete pair before a potentially collecting box.
    ///
    /// # Safety
    /// The caller roots the receiver and proves the field coordinates and type.
    /// Root the returned leaf before the next safepoint.
    pub(in crate::vm) unsafe fn box_wide_field(
        &mut self,
        receiver: GcSlot,
        offset: usize,
        layout: WideEnum,
    ) -> Result<GcSlot, Fault> {
        let shape = GroupLayout::Enum(layout);
        // SAFETY: the rooted receiver remains live until both words are copied.
        unsafe { check_field_tag(self.heap, receiver, FieldTag::Struct) }?;
        let words = unsafe { self.heap.scalars(receiver) }?
            .get(offset..)
            .and_then(|tail| Components::read(shape, tail, || GcSlot::NULL))
            .ok_or(Fault::InvalidAggregateLayout)?;
        self.materialize(shape, words)
    }

    /// Check the complete managed value and destination span before the first write.
    ///
    /// # Safety
    /// The caller roots both operands and proves the exact mutable field and type.
    pub(in crate::vm) unsafe fn store_wide_field(
        &mut self,
        receiver: GcSlot,
        offset: usize,
        layout: WideEnum,
        value: GcSlot,
    ) -> Result<(), Fault> {
        // SAFETY: the receiver remains live under the caller's field proof.
        unsafe { check_field_tag(self.heap, receiver, FieldTag::Struct) }?;
        self.reject_host_storage(&[value])?;
        let words = self.components(GroupLayout::Enum(layout), value)?;
        // SAFETY: the checked words are disjoint from this live scalar tail.
        unsafe {
            self.heap
                .set_scalars(receiver, offset, words.words.as_slice())
        }
        .map_err(|err| {
            if matches!(err, GcError::InvalidIndex) {
                Fault::InvalidAggregateLayout
            } else {
                err.into()
            }
        })
    }
}
