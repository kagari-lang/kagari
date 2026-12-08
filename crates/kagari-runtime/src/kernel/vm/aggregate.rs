use std::sync::Arc;

use kagari_bytecode::compact::program::SlotBank;

use crate::kernel::{
    code::aggregate::{AggregateSite, FieldTag},
    heap::{GcError, GcHeap, GcSlot, error_origins::ErrorTrace},
};

use super::{CallFrame, Execution, Fault};

pub(super) enum TailAllocation {
    Ordinary(u16),
    Tuple,
    Reporting(u16, Arc<ErrorTrace>),
}

impl Execution<'_> {
    pub(super) fn construct_tail(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        allocation: TailAllocation,
        counts: [usize; 2],
    ) -> Result<(), Fault> {
        // The entire outgoing window is still rooted if this allocation polls GC.
        self.poll()?;
        let object = self.allocate_tail(frame, bases, counts, allocation)?;
        self.publish_tail(frame, dst, object);
        Ok(())
    }

    pub(super) fn allocate_tail(
        &mut self,
        frame: CallFrame,
        bases: [u32; 2],
        [refs, scalars]: [usize; 2],
        allocation: TailAllocation,
    ) -> Result<GcSlot, Fault> {
        let ref_start = frame.ref_base as usize + bases[0] as usize;
        let scalar_start = frame.scalar_base as usize + bases[1] as usize;
        let refs = &self.scratch.refs[ref_start..ref_start + refs];
        let scalars = &self.scratch.scalars[scalar_start..scalar_start + scalars];
        if !matches!(allocation, TailAllocation::Tuple) {
            self.reject_host_storage(refs)?;
        }
        // SAFETY: staging holds verified live edges, and the verified Result
        // constructor is the only path supplying a trace. These allocations
        // do not collect. The caller publishes success before another safepoint.
        Ok(unsafe {
            match allocation {
                TailAllocation::Ordinary(tag) => self.heap.alloc(tag, refs, scalars),
                TailAllocation::Tuple => self.heap.alloc_tuple(refs, scalars),
                TailAllocation::Reporting(tag, trace) => {
                    self.heap.alloc_with_error_trace(tag, refs, scalars, trace)
                }
            }
        }?)
    }

    pub(super) fn publish_tail(&mut self, frame: CallFrame, dst: u32, object: GcSlot) {
        // Root the initialized result before consuming all staged arguments.
        self.scratch.refs[frame.ref_base as usize + dst as usize] = object;
        let body = self.body(frame);
        let ref_out = frame.ref_base as usize + body.total_refs;
        let scalar_out = frame.scalar_base as usize + body.total_scalars;
        self.scratch.refs[ref_out..].fill(GcSlot::NULL);
        self.scratch.scalars[scalar_out..].fill(0);
    }

    pub(super) fn read_aggregate(
        &mut self,
        frame: CallFrame,
        receiver: u32,
        dst: u32,
        site: AggregateSite,
    ) -> Result<(), Fault> {
        let ref_base = frame.ref_base as usize;
        let scalar_dst = frame.scalar_base as usize + dst as usize;
        let receiver = self.scratch.refs[ref_base + receiver as usize];
        // SAFETY: the verifier checks a live exact-type receiver bank slot;
        // checked ingress, moves, construction and tracing preserve ownership.
        // No safepoint separates the tag check, tail load, and result write.
        match site {
            AggregateSite::Field { tag, bank, offset } => {
                unsafe { check_field_tag(self.heap, receiver, tag) }?;
                match bank {
                    SlotBank::Ref => {
                        // SAFETY: same live receiver as the tag read above.
                        let value = unsafe { self.heap.refs(receiver) }?
                            .get(offset)
                            .copied()
                            .ok_or(Fault::InvalidAggregateLayout)?;
                        self.scratch.refs[ref_base + dst as usize] = value;
                    }
                    SlotBank::Scalar => {
                        // SAFETY: same live receiver as the tag read above.
                        let value = unsafe { self.heap.scalars(receiver) }?
                            .get(offset)
                            .copied()
                            .ok_or(Fault::InvalidAggregateLayout)?;
                        self.scratch.scalars[scalar_dst] = value;
                    }
                }
            }
            AggregateSite::EnumTag { variants } | AggregateSite::TestVariant { variants, .. } => {
                let tag = unsafe { self.heap.layout_tag(receiver) }?;
                if usize::from(tag) >= variants {
                    return Err(Fault::InvalidAggregateLayout);
                }
                self.scratch.scalars[scalar_dst] = match site {
                    AggregateSite::EnumTag { .. } => u64::from(tag),
                    AggregateSite::TestVariant { expected, .. } => u64::from(tag == expected),
                    _ => unreachable!("linked enum tag site"),
                };
            }
            AggregateSite::Construct { .. } => unreachable!("linked aggregate read site"),
        }
        Ok(())
    }

    pub(super) fn write_struct_field(
        &mut self,
        frame: CallFrame,
        receiver: u32,
        src: u32,
        site: AggregateSite,
    ) -> Result<(), Fault> {
        let AggregateSite::Field {
            tag: FieldTag::Struct,
            bank,
            offset,
        } = site
        else {
            unreachable!("linked struct write site");
        };
        let refs = frame.ref_base as usize;
        let parent = self.scratch.refs[refs + receiver as usize];
        // SAFETY: checked entry roots enforce same-heap liveness; the verifier
        // proves the exact mutable field and both already-evaluated local types.
        // The image's retained layout contract fixes this offset across reloads.
        unsafe { check_field_tag(self.heap, parent, FieldTag::Struct) }?;
        // SAFETY: no safepoint follows the check. The child is a same-heap edge
        // or a leased immutable literal, and the store checks its tail bounds.
        let published = match bank {
            SlotBank::Ref => {
                let child = self.scratch.refs[refs + src as usize];
                self.reject_host_storage(&[child])?;
                unsafe { self.heap.set_ref(parent, offset, child) }
            }
            SlotBank::Scalar => {
                let bits = self.scratch.scalars[frame.scalar_base as usize + src as usize];
                unsafe { self.heap.set_scalar(parent, offset, bits) }
            }
        };
        published.map_err(|error| match error {
            GcError::InvalidIndex => Fault::InvalidAggregateLayout,
            error => Fault::Heap(error),
        })
    }
}

// Caller keeps the receiver live in this heap through the check.
unsafe fn check_field_tag(heap: &GcHeap, receiver: GcSlot, tag: FieldTag) -> Result<(), Fault> {
    if matches!(tag, FieldTag::Tuple) {
        return unsafe { heap.tuple_refs(receiver) }
            .map(|_| ())
            .ok_or(Fault::InvalidAggregateLayout);
    }
    let actual = unsafe { heap.layout_tag(receiver) }?;
    match tag {
        FieldTag::Enum(expected) if actual != expected => {
            Err(Fault::WrongEnumVariant { expected, actual })
        }
        FieldTag::Struct if actual != 0 => Err(Fault::InvalidAggregateLayout),
        _ => Ok(()),
    }
}
