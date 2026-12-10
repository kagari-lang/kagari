//! Synchronous handoff from a suspended native caller.
use std::{slice, sync::Arc};

use kagari_bytecode::word::{Opcode, ResultSlot, read::PreparedInstruction};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, PreparedFunc},
    vm::{
        CallFrame, Execution, Fault, FaultOrigin, Returned, RunOutcome,
        call::{CallHandoff, CallPrefix, ScriptCall},
        dispatch::ReturnBoundary,
        interfaces::InterfaceDispatch,
    },
};

impl Execution<'_> {
    /// `None` signals a verified self-tail restart. A fault leaves the exact
    /// failing frame live for the enclosing execution boundary to diagnose.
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
        let caller = *self.scratch.frames.last().expect("native caller");
        let caller_lease = Arc::clone(self.frame_lease(caller));
        let caller_body = caller_lease
            .body(caller.body)
            .expect("admitted native caller body");
        let instruction = caller_body.instruction(pc);
        if !matches!(instruction.opcode, Opcode::CallDirect | Opcode::CallHelper) {
            // SAFETY: dispatch is still at the exact verified call site, with
            // its same outgoing snapshot or rooted windows.
            return unsafe {
                self.call_dynamic_from_jit(caller, caller_body, instruction, args, origin)
            }
            .map(Some);
        }
        self.poll()?;
        let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
        let target = instruction.extension().function_target();
        let bases = [instruction.a(), instruction.b()];
        let (index, lease, retained) = if instruction.opcode == Opcode::CallDirect {
            let slot = FunctionRef::new(target as usize);
            let index = self.image.body_index(slot).ok_or(Fault::InvalidEntry)?;
            (index, &self.image.code, None)
        } else {
            (
                BodyIndex::new(target),
                &caller_lease,
                (caller.image != 0).then(|| Arc::clone(&caller_lease)),
            )
        };
        let callee = lease.body(index).ok_or(Fault::InvalidEntry)?;
        let handoff = CallHandoff::new(caller_body, caller, bases);
        if !args.is_null() {
            // SAFETY: the call site's sealed contract matches the selected signature.
            unsafe {
                self.stage_snapshot(
                    args,
                    &handoff,
                    callee.ref_param_count,
                    callee.scalar_param_count,
                    result,
                )?;
            }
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
        self.finish_jit_child(floor, origin).map(Some)
    }

    // Keep callback and receiver selection off direct/exact script admission.
    #[inline(never)]
    unsafe fn call_dynamic_from_jit(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        instruction: PreparedInstruction,
        args: *const u64,
        origin: &mut FaultOrigin,
    ) -> Result<Returned, Fault> {
        let ext = instruction.extension();
        match instruction.opcode {
            Opcode::CallNative => {
                let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
                if !args.is_null() {
                    let [refs, scalars] = self
                        .image
                        .native_call(ext.function_target())
                        .argument_counts;
                    let handoff =
                        CallHandoff::new(caller_body, caller, [instruction.a(), instruction.b()]);
                    // SAFETY: the verified site and installed import agree on the scalar window.
                    unsafe { self.stage_snapshot(args, &handoff, refs, scalars, result)? };
                }
                self.call_native(caller, instruction)?;
                Ok(self.completed_jit_call(caller, result))
            }
            Opcode::CallClosure if args.is_null() => {
                self.poll()?;
                let floor = self.scratch.frames.len();
                self.call_closure(caller_body, &instruction, true)?;
                self.finish_jit_child(floor, origin)
            }
            Opcode::CallInterface if args.is_null() => {
                self.poll()?;
                let floor = self.scratch.frames.len();
                let result = ext.interface_result().ok_or(Fault::InvalidEntry)?;
                match self.call_interface(
                    caller,
                    instruction.a(),
                    ext.interface_contract(),
                    [instruction.b(), instruction.c()],
                    result,
                    true,
                )? {
                    InterfaceDispatch::CompletedNative => {
                        Ok(self.completed_jit_call(caller, result))
                    }
                    InterfaceDispatch::EnteredScript => self.finish_jit_child(floor, origin),
                }
            }
            _ => Err(Fault::InvalidEntry),
        }
    }

    /// Transfer only scalar bits from a verified native stack snapshot.
    unsafe fn stage_snapshot(
        &mut self,
        args: *const u64,
        handoff: &CallHandoff,
        refs: usize,
        scalars: usize,
        result: ResultSlot,
    ) -> Result<(), Fault> {
        if refs != 0 || matches!(result, ResultSlot::Ref(_)) {
            return Err(Fault::InvalidEntry);
        }
        if scalars != 0 {
            let start = handoff.argument_bases()[1];
            let dest = self
                .scratch
                .scalars
                .get_mut(start..start + scalars)
                .ok_or(Fault::InvalidEntry)?;
            // SAFETY: the sealed caller supplies `scalars` readable canonical
            // words in its native frame, disjoint from the Runtime bank.
            dest.copy_from_slice(unsafe { slice::from_raw_parts(args, dest.len()) });
        }
        Ok(())
    }

    fn completed_jit_call(&self, caller: CallFrame, result: ResultSlot) -> Returned {
        match result {
            ResultSlot::Unit => Returned::Unit,
            ResultSlot::Scalar(slot) => {
                Returned::Scalar(self.scratch.scalars[caller.scalar_base as usize + slot as usize])
            }
            ResultSlot::Ref(slot) => {
                Returned::Ref(self.scratch.refs[caller.ref_base as usize + slot as usize])
            }
        }
    }

    #[inline]
    pub(super) fn finish_jit_child(
        &mut self,
        floor: usize,
        origin: &mut FaultOrigin,
    ) -> Result<Returned, Fault> {
        let returned = match self.drive_until_boundary(
            floor,
            ReturnBoundary::Internal,
            origin,
            &mut None,
            None,
            true,
        )? {
            RunOutcome::Complete(returned) => returned,
            RunOutcome::Waiting(_) | RunOutcome::Yielded { .. } => {
                return Err(Fault::SuspensionUnavailable);
            }
        };
        let frame = *self.scratch.frames.last().expect("completed callee");
        self.return_to_caller(frame, returned)?;
        Ok(returned)
    }
}
