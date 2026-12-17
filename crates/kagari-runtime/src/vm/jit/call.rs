//! Synchronous handoff from a suspended native caller.
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{slice, sync::Arc};

use kagari_bytecode::word::{
    Opcode, ResultSlot,
    read::{Dispatch, PreparedInstruction},
};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, PreparedFunc},
    vm::{
        CallFrame, Execution, Fault, FaultOrigin, Returned,
        call::{CallHandoff, CallPrefix, ScriptCall},
        group::GroupValue,
        interfaces::{InterfaceDispatch, InterfaceMode},
        roots::RootSite,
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
        let caller = *self.scratch.frames.last().expect("native caller");
        // Only retained callers need a separate owner across reentry.
        // The active image outlives this invocation.
        let retained;
        let caller_lease = if caller.image == 0 {
            &self.image.code
        } else {
            retained = Arc::clone(self.frame_lease(caller));
            &retained
        };
        let caller_body = caller_lease
            .body(caller.body)
            .expect("admitted native caller body");
        let caller = self.publish_site(caller_body.exec_pc(pc), RootSite::Suspended);
        let instruction = *caller_body.record(caller.pc);
        #[cfg(feature = "jit-dump")]
        jit_metrics::helper(
            caller_lease.image_id(),
            caller.body.index(),
            pc,
            instruction.opcode(),
        );
        if instruction.opcode() == Opcode::CallNative {
            let ext = instruction.extension();
            let linked = self.image.native_call(ext.function_target());
            if instruction.dispatch == Dispatch::GroupBuffer {
                // The caller must have staged the live receiver. A scalar
                // snapshot cannot represent this operation.
                if !args.is_null() {
                    return Err(Fault::InvalidEntry);
                }
                let mut registers = self.scratch.registers(caller);
                registers.group_buffer(
                    self.heap,
                    linked,
                    &instruction,
                    caller_body.local_refs,
                    self.cancel,
                )?;
                // Only the machine callback needs a second copy of the
                // published result in its disjoint reply area.
                return Ok(Some(match instruction.direct_result() {
                    Some(ResultSlot::Scalar(dst)) => {
                        let first = dst as usize;
                        Returned::Group(GroupValue::Pair([
                            registers.scalars[first],
                            registers.scalars[first + 1],
                        ]))
                    }
                    Some(ResultSlot::Unit) => Returned::Unit,
                    _ => return Err(Fault::InvalidEntry),
                }));
            }
            let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
            let handoff = CallHandoff::new(caller_body, caller, [instruction.a(), instruction.b()]);
            if !args.is_null() {
                let [refs, scalars] = linked.argument_counts;
                // SAFETY: the verified site and installed import agree on the scalar window.
                unsafe { self.stage_snapshot(args, &handoff, refs, scalars, result)? };
            }
            self.check_cancel()?;
            self.call_linked_native(caller, result, linked, handoff)?;
            return Ok(Some(self.completed_jit_call(caller, result)));
        }
        if !matches!(
            instruction.opcode(),
            Opcode::CallDirect | Opcode::CallHelper
        ) {
            if !args.is_null() {
                return Err(Fault::InvalidEntry);
            }
            return self
                .call_dynamic_from_jit(caller, caller_body, instruction, origin)
                .map(Some);
        }
        self.check_cancel()?;
        let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
        let target = instruction.extension().function_target();
        let bases = [instruction.a(), instruction.b()];
        let managed = instruction.dispatch == Dispatch::ManagedDirect;
        let original = if instruction.dispatch == Dispatch::SplitDirect
            || (caller.image != 0 && instruction.opcode() == Opcode::CallDirect)
        {
            let slot = FunctionRef::new(target as usize);
            Some(
                caller_lease
                    .direct_target(slot, managed)
                    .ok_or(Fault::InvalidEntry)?
                    .1,
            )
        } else {
            None
        };
        let target = if instruction.opcode() == Opcode::CallDirect {
            let slot = FunctionRef::new(target as usize);
            ScriptCall::direct(self.image, slot, managed).ok_or(Fault::InvalidEntry)?
        } else {
            let index = BodyIndex::new(target);
            ScriptCall {
                index,
                body: caller_lease.body(index).ok_or(Fault::InvalidEntry)?,
                retained: (caller.image != 0).then(|| Arc::clone(caller_lease)),
                prefix: CallPrefix::None,
            }
        };
        let handoff = CallHandoff::new(caller_body, caller, bases);
        if !args.is_null() {
            // A managed window can never arrive as a scalar snapshot.
            if instruction.dispatch == Dispatch::SplitDirect {
                return Err(Fault::InvalidEntry);
            }
            let source = original.unwrap_or(target.body);
            // SAFETY: the native snapshot has the caller's sealed width,
            // including any split parameters in that exact image.
            unsafe {
                self.stage_snapshot(
                    args,
                    &handoff,
                    source.ref_param_count,
                    source.scalar_param_count,
                    result,
                )?;
            }
        }
        if !args.is_null()
            && instruction.opcode() == Opcode::CallDirect
            && instruction.is_self_tail()
            && self
                .restart_self_tail(caller, caller_body, target.index, bases[1])
                .is_some()
        {
            return Ok(None);
        }
        let floor = self.scratch.frames.len();
        if let Some(original) = original {
            self.admit_adapted_direct(handoff, original, target, &instruction, true)?;
        } else {
            self.admit_script_call(handoff, target, result, true)?;
        }
        self.finish_jit_child(floor, origin).map(Some)
    }

    // Keep callback and receiver selection off direct/exact script admission.
    #[inline(never)]
    fn call_dynamic_from_jit(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        instruction: PreparedInstruction,
        origin: &mut FaultOrigin,
    ) -> Result<Returned, Fault> {
        match instruction.opcode() {
            Opcode::CallClosure => {
                self.check_cancel()?;
                let floor = self.scratch.frames.len();
                self.call_closure(caller_body, &instruction, true)?;
                self.finish_jit_child(floor, origin)
            }
            Opcode::CallInterface => {
                let floor = self.scratch.frames.len();
                match self.call_interface(caller, &instruction, InterfaceMode::Native)? {
                    InterfaceDispatch::CompletedNative(result) => {
                        Ok(self.completed_jit_call(caller, result))
                    }
                    InterfaceDispatch::Script => self.finish_jit_child(floor, origin),
                    InterfaceDispatch::InBatch => {
                        unreachable!("native calls cannot batch VM frames")
                    }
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
        let returned = self.run_sync(floor, origin)?;
        let frame = *self.scratch.frames.last().expect("completed callee");
        self.return_to_caller(frame, returned)
    }
}
