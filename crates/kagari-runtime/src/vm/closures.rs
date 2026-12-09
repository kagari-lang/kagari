use std::{slice, sync::Arc};

use kagari_bytecode::word::{Opcode, read::PreparedInstruction};
use kagari_types::ty::TyKind;

use crate::{
    code::{BodyIndex, ClosureTarget, CodeLease, PreparedFunc, ProgramImage},
    heap::{GcError, GcHeap, GcSlot, callables::Callable},
};

use super::{
    CallFrame, Execution, Fault, ReturnTo,
    call::{CallHandoff, CallPrefix, Captures, ScriptCall},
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

    #[inline(never)]
    pub(super) fn try_call_active_closure(
        &mut self,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> bool {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return false;
        }
        let caller = *self.scratch.frames.last().expect("active caller");
        if caller.image != 0 {
            return false;
        }
        let receiver = self.scratch.refs[caller.ref_base as usize + instruction.a() as usize];
        let Ok(plan) = closure_plan(
            self.image,
            self.heap,
            caller_body,
            instruction.a(),
            receiver,
        ) else {
            return false;
        };
        if plan.retained.is_some() {
            return false;
        }
        CallHandoff::new(caller_body, caller, [instruction.b(), instruction.c()])
            .try_enter_active(
                self.scratch,
                plan.script(),
                instruction
                    .extension()
                    .closure_result()
                    .expect("verified closure result"),
                self.limits,
            )
            .is_some()
    }

    #[inline(never)]
    pub(super) fn call_closure(
        &mut self,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let caller = *self.scratch.frames.last().expect("active caller");
        let receiver = self.scratch.refs[caller.ref_base as usize + instruction.a() as usize];
        let plan = closure_plan(
            self.image,
            self.heap,
            caller_body,
            instruction.a(),
            receiver,
        )?;
        let result = instruction
            .extension()
            .closure_result()
            .expect("verified closure result");
        CallHandoff::new(caller_body, caller, [instruction.b(), instruction.c()])
            .reserve(
                self.scratch,
                plan.script(),
                ReturnTo::Caller(result),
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

struct ClosurePlan<'a> {
    index: BodyIndex,
    body: &'a PreparedFunc,
    retained: Option<&'a Arc<CodeLease>>,
    prefix: CallPrefix<'a>,
}

impl<'a> ClosurePlan<'a> {
    fn script(self) -> ScriptCall<'a, 'a> {
        ScriptCall {
            index: self.index,
            body: self.body,
            retained: self.retained.cloned(),
            prefix: self.prefix,
        }
    }
}

fn closure_plan<'a>(
    image: &'a ProgramImage,
    heap: &'a GcHeap,
    caller_body: &PreparedFunc,
    source: u32,
    receiver: GcSlot,
) -> Result<ClosurePlan<'a>, Fault> {
    let TyKind::Function { params, result } = caller_body.closure_type(source).kind() else {
        unreachable!("verified closure receiver type");
    };
    // SAFETY: the caller keeps the receiver in a live local until admission
    // finishes. No collecting or reentrant work occurs in either route.
    let target = unsafe { heap.callable(receiver) }.ok_or(Fault::InvalidCallable)?;
    let (owner, index, generated) = match target {
        Callable::Named(slot) => (
            &image.code,
            image.body_index(slot).ok_or(Fault::InvalidCallable)?,
            false,
        ),
        Callable::Generated { lease, body } => (lease, body, true),
    };
    let body = owner.body(index).ok_or(Fault::InvalidCallable)?;
    if owner.lineage_id() != image.code.lineage_id()
        || body.signature.params != *params
        || body.signature.result != **result
        || generated != body.closure_captures.is_some()
    {
        return Err(Fault::InvalidCallable);
    }
    let prefix = if let Some(counts) = body.closure_captures {
        // SAFETY: the same immutable tails remain rooted by the receiver.
        let captures = unsafe {
            Captures {
                refs: heap.refs(receiver)?,
                scalars: heap.scalars(receiver)?,
            }
        };
        if [captures.refs.len(), captures.scalars.len()] != counts {
            return Err(Fault::InvalidCallable);
        }
        CallPrefix::Closure(captures)
    } else {
        CallPrefix::None
    };
    Ok(ClosurePlan {
        index,
        body,
        retained: (owner.image_id() != image.image_id()).then_some(owner),
        prefix,
    })
}
