use std::sync::Arc;

use kagari_bytecode::compact::program::SlotBank;

use crate::kernel::{
    code::aggregate::AggregateSite,
    heap::{GcError, GcSlot, error_origins::ErrorTrace},
};

use super::{CallFrame, Execution, Fault};

impl Execution<'_> {
    pub(super) fn construct_tail(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        tag: u16,
        counts: [usize; 2],
    ) -> Result<(), Fault> {
        // The entire outgoing window is still rooted if this allocation polls GC.
        self.poll()?;
        let object = self.allocate_tail(frame, bases, tag, counts, None)?;
        self.publish_tail(frame, dst, object);
        Ok(())
    }

    pub(super) fn allocate_tail(
        &mut self,
        frame: CallFrame,
        bases: [u32; 2],
        tag: u16,
        [refs, scalars]: [usize; 2],
        error_trace: Option<Arc<ErrorTrace>>,
    ) -> Result<GcSlot, Fault> {
        let ref_start = frame.ref_base as usize + bases[0] as usize;
        let scalar_start = frame.scalar_base as usize + bases[1] as usize;
        let refs = &self.scratch.refs[ref_start..ref_start + refs];
        let scalars = &self.scratch.scalars[scalar_start..scalar_start + scalars];
        self.reject_host_storage(refs)?;
        // SAFETY: staging holds verified live edges, and the verified Result
        // constructor is the only path supplying a trace. Neither allocation
        // collects. The caller publishes success before another safepoint.
        Ok(unsafe {
            match error_trace {
                Some(trace) => self.heap.alloc_with_error_trace(tag, refs, scalars, trace),
                None => self.heap.alloc(tag, refs, scalars),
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
        let tag = unsafe { self.heap.layout_tag(receiver) }?;
        match site {
            AggregateSite::Field {
                variant,
                bank,
                offset,
            } => {
                check_field_tag(tag, variant)?;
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
            variant: None,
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
        check_field_tag(unsafe { self.heap.layout_tag(parent) }?, None)?;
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

fn check_field_tag(tag: u16, variant: Option<u16>) -> Result<(), Fault> {
    match variant {
        Some(expected) if tag != expected => Err(Fault::WrongEnumVariant {
            expected,
            actual: tag,
        }),
        None if tag != 0 => Err(Fault::InvalidAggregateLayout),
        _ => Ok(()),
    }
}
