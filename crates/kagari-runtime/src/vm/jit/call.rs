//! Synchronous handoff from a suspended native caller.
use std::{slice, sync::Arc};

use kagari_bytecode::word::{Opcode, ResultSlot};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::BodyIndex,
    vm::{
        Execution, Fault, FaultOrigin, Returned, RunOutcome,
        call::{CallHandoff, CallPrefix, ScriptCall},
        dispatch::ReturnBoundary,
    },
};

impl Execution<'_> {
    /// `None` signals a verified self-tail restart. Ordinary success restores
    /// the caller's banks and advances it; a fault leaves the exact failing
    /// frame live for the enclosing execution boundary to diagnose and unwind.
    ///
    /// # Safety
    /// The top frame is an entered native caller, `pc` its projected call site,
    /// and `args` is null for outgoing banks already staged in Scratch, or
    /// points to a readable canonical snapshot for a scalar-only call.
    pub(super) unsafe fn call_from_jit(
        &mut self,
        pc: usize,
        args: *const u64,
        origin: &mut FaultOrigin,
    ) -> Result<Option<Returned>, Fault> {
        self.advance(pc);
        self.poll()?;
        let caller = *self.scratch.frames.last().expect("native caller");
        let caller_lease = Arc::clone(self.frame_lease(caller));
        let caller_body = caller_lease
            .body(caller.body)
            .expect("admitted native caller body");
        let instruction = caller_body.instruction(pc);
        let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;

        let target = instruction.extension().function_target();
        let (index, lease, retained) = match instruction.opcode {
            Opcode::CallDirect => {
                let slot = FunctionRef::new(target as usize);
                let index = self.image.body_index(slot).ok_or(Fault::InvalidEntry)?;
                (index, &self.image.code, None)
            }
            Opcode::CallHelper => (
                BodyIndex::new(target),
                &caller_lease,
                (caller.image != 0).then(|| Arc::clone(&caller_lease)),
            ),
            _ => return Err(Fault::InvalidEntry),
        };
        let callee = lease.body(index).ok_or(Fault::InvalidEntry)?;
        if !args.is_null() && (callee.ref_param_count != 0 || matches!(result, ResultSlot::Ref(_)))
        {
            return Err(Fault::InvalidEntry);
        }
        let bases = [instruction.a(), instruction.b()];
        let handoff = CallHandoff::new(caller_body, caller, bases);
        if !args.is_null() && callee.scalar_param_count != 0 {
            let start = handoff.argument_bases()[1];
            let dest = self
                .scratch
                .scalars
                .get_mut(start..start + callee.scalar_param_count)
                .ok_or(Fault::InvalidEntry)?;
            // SAFETY: the seal proved the exact scalar window and reload keeps
            // the bound signature. Args are in the suspended native frame,
            // disjoint from Scratch, and only read during this copy.
            dest.copy_from_slice(unsafe { slice::from_raw_parts(args, dest.len()) });
        }
        if !args.is_null()
            && instruction.opcode == Opcode::CallDirect
            && instruction.is_self_tail()
            && self
                .restart_self_tail(
                    caller,
                    caller_body,
                    FunctionRef::new(target as usize),
                    bases[1],
                )
                .is_some()
        {
            return Ok(None);
        }
        let floor = self.scratch.frames.len();
        self.admit_script_call(
            handoff,
            ScriptCall {
                index,
                body: callee,
                retained,
                prefix: CallPrefix::None,
            },
            result,
            true,
        )?;
        let returned = match self.drive_until_boundary(
            floor,
            ReturnBoundary::Internal,
            origin,
            &mut None,
            None,
        )? {
            RunOutcome::Complete(returned) => returned,
            RunOutcome::Waiting(_) | RunOutcome::Yielded => {
                return Err(Fault::SuspensionUnavailable);
            }
        };
        let frame = *self.scratch.frames.last().expect("completed callee");
        self.return_to_caller(frame, returned)?;
        Ok(Some(returned))
    }
}
