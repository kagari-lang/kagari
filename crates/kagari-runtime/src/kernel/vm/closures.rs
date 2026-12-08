use std::{slice, sync::Arc};

use kagari_bytecode::compact::word::{Opcode, ResultSlot};
use kagari_types::ty::TyKind;

use crate::kernel::{
    code::ClosureTarget,
    heap::{GcError, callables::Callable},
};

use super::{
    CallFrame, Execution, Fault, ReturnTo,
    call::{CallPrefix, Captures, ScriptCall},
};

impl Execution<'_> {
    pub(super) fn make_closure(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        target: ClosureTarget,
    ) -> Result<(), Fault> {
        // Both outgoing banks still protect all staged captures at this poll.
        self.poll()?;
        let (target, [refs, scalars]) = match target {
            ClosureTarget::Named(slot) => (Callable::Named(slot), [0, 0]),
            ClosureTarget::Exact(index) => {
                let lease = self.frame_lease(frame);
                let counts = lease
                    .body(index)
                    .and_then(|body| body.closure_captures)
                    .expect("linked capture layout");
                (
                    Callable::Generated {
                        lease: Arc::clone(lease),
                        body: index,
                    },
                    counts,
                )
            }
        };
        let ref_start = frame.ref_base as usize + bases[0] as usize;
        let scalar_start = frame.scalar_base as usize + bases[1] as usize;
        self.check_parkable(&self.scratch.refs[ref_start..ref_start + refs], false)?;
        // SAFETY: the verifier checks the exact capture carriers in these
        // outgoing windows. Allocation does not collect or change the banks.
        let object = unsafe {
            self.heap.alloc_callable(
                target,
                &self.scratch.refs[ref_start..ref_start + refs],
                &self.scratch.scalars[scalar_start..scalar_start + scalars],
            )?
        };
        self.publish_tail(frame, dst, object);
        Ok(())
    }

    pub(super) fn call_closure(
        &mut self,
        caller: CallFrame,
        receiver: u32,
        bases: [u32; 2],
        result_slot: ResultSlot,
    ) -> Result<(), Fault> {
        let handoff = self.call_handoff(caller, bases);
        let TyKind::Function { params, result } = self.body(caller).closure_type(receiver).kind()
        else {
            unreachable!("verified closure receiver type");
        };
        let receiver = self.scratch.refs[caller.ref_base as usize + receiver as usize];
        // SAFETY: the receiver is a live caller local and no collecting or
        // reentrant work follows before the callee roots its captures.
        let target = unsafe { self.heap.callable(receiver) }.ok_or(Fault::InvalidCallable)?;
        let (owner, index, generated) = match &target {
            Callable::Named(slot) => (
                &self.image.code,
                self.image.body_index(*slot).ok_or(Fault::InvalidCallable)?,
                false,
            ),
            Callable::Generated { lease, body } => (lease, *body, true),
        };
        let body = owner.body(index).ok_or(Fault::InvalidCallable)?;
        if owner.lineage_id() != self.image.code.lineage_id()
            || body.signature.params != *params
            || body.signature.result != **result
            || generated != body.closure_captures.is_some()
        {
            return Err(Fault::InvalidCallable);
        }
        if !generated {
            handoff
                .reserve(
                    self.scratch,
                    ScriptCall {
                        index,
                        body,
                        retained: None,
                        prefix: CallPrefix::None,
                    },
                    ReturnTo::Caller(result_slot),
                    self.limits,
                )?
                .enter(self.scratch);
            return Ok(());
        }
        // SAFETY: same live object as for the metadata lookup. Its tails are
        // immutable, and their reference edges remain rooted by the receiver.
        let captures = unsafe {
            Captures {
                refs: self.heap.refs(receiver)?,
                scalars: self.heap.scalars(receiver)?,
            }
        };
        if [captures.refs.len(), captures.scalars.len()] != body.closure_captures.unwrap_or([0, 0])
        {
            return Err(Fault::InvalidCallable);
        }
        let retained = (owner.image_id() != self.image.image_id()).then(|| Arc::clone(owner));
        handoff
            .reserve(
                self.scratch,
                ScriptCall {
                    index,
                    body,
                    retained,
                    prefix: CallPrefix::Closure(captures),
                },
                ReturnTo::Caller(result_slot),
                self.limits,
            )?
            .enter(self.scratch);
        Ok(())
    }

    pub(super) fn cell(
        &mut self,
        frame: CallFrame,
        opcode: Opcode,
        cell: u32,
        value: u32,
    ) -> Result<(), Fault> {
        let ref_base = frame.ref_base as usize;
        let cell = ref_base + cell as usize;
        let reference = ref_base + value as usize;
        let scalar = frame.scalar_base as usize + value as usize;
        match opcode {
            Opcode::MakeCellRef => {
                self.poll()?;
                let payload = self.scratch.refs[reference];
                self.check_parkable(slice::from_ref(&payload), false)?;
                // SAFETY: the exact payload is live in the verified ref local.
                self.scratch.refs[cell] = unsafe { self.heap.alloc(0, &[payload], &[]) }?;
            }
            Opcode::MakeCellScalar => {
                self.poll()?;
                self.scratch.refs[cell] =
                    self.heap.alloc_leaf(0, &[self.scratch.scalars[scalar]])?;
            }
            Opcode::ReadCellRef => {
                // SAFETY: verification distinguishes the cell from its payload.
                let refs = unsafe { self.heap.refs(self.scratch.refs[cell]) }?;
                self.scratch.refs[reference] = *refs.first().ok_or(GcError::InvalidIndex)?;
            }
            Opcode::ReadCellScalar => {
                // SAFETY: the cell is a live, exact scalar carrier.
                let scalars = unsafe { self.heap.scalars(self.scratch.refs[cell]) }?;
                self.scratch.scalars[scalar] = *scalars.first().ok_or(GcError::InvalidIndex)?;
            }
            Opcode::WriteCellRef => {
                self.check_parkable(slice::from_ref(&self.scratch.refs[reference]), false)?;
                // SAFETY: both operands are verified live; the STW heap stores
                // the same-heap edge without collecting or reentering.
                unsafe {
                    self.heap
                        .set_ref(self.scratch.refs[cell], 0, self.scratch.refs[reference])
                }?;
            }
            Opcode::WriteCellScalar => {
                // SAFETY: the cell and payload match the verified scalar type.
                unsafe {
                    self.heap
                        .set_scalar(self.scratch.refs[cell], 0, self.scratch.scalars[scalar])
                }?;
            }
            _ => unreachable!("linked cell operation"),
        }
        Ok(())
    }
}
