//! Synchronous handoff from a suspended native caller.
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{slice, sync::Arc};

use super::Reply;
use kagari_bytecode::verify::groups::Action;
use kagari_bytecode::word::{Opcode, ResultSlot, read::PreparedInstruction};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, PreparedFunc},
    native::binding::NativeInvoker,
    vm::{
        CallFrame, Execution, Fault, FaultOrigin, ReturnTo, Returned,
        aggregate::value::Components,
        call::{CallHandoff, CallPrefix, ScriptCall},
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
    ) -> Result<Option<Reply>, Fault> {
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
        let (instruction, site) = caller_body.native_site(caller.pc);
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
            if let Some(Action::WideBuffer { base, result }) = site {
                // The caller must have staged the live receiver. A scalar
                // snapshot cannot represent this operation.
                if !args.is_null() {
                    return Err(Fault::InvalidEntry);
                }
                let mut registers = self.scratch.registers(caller);
                let source = base.map_or(instruction.b() as usize, usize::from);
                let NativeInvoker::Buffer(buffer) = &linked.invoker else {
                    return Err(Fault::InvalidEntry);
                };
                let element = result.map_or(source + linked.argument_counts[1], usize::from);
                registers.wide_buffer(
                    self.heap,
                    *buffer,
                    [instruction.a() as usize, source, element],
                    caller_body.local_refs..registers.refs.len(),
                    self.cancel,
                )?;
                return Ok(Some(match result {
                    Some(first) => {
                        let first = usize::from(first);
                        Reply::Components(Components::pair([
                            registers.scalars[first],
                            registers.scalars[first + 1],
                        ]))
                    }
                    None => Reply::Value(Returned::Unit),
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
            return Ok(Some(Reply::Value(self.completed_jit_call(caller, result))));
        }
        if !matches!(
            instruction.opcode(),
            Opcode::CallDirect | Opcode::CallHelper
        ) {
            if !args.is_null() {
                return Err(Fault::InvalidEntry);
            }
            return self
                .call_dynamic_from_jit(caller, caller_body, instruction, site, origin)
                .map(Some);
        }
        self.check_cancel()?;
        let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
        let target = instruction.extension().function_target();
        let mut bases = [instruction.a(), instruction.b()];
        let mut inputs = &[][..];
        let mut grouped_result = false;
        if let Some(Action::Call { base, result }) = site {
            if let Some(base) = base {
                bases[1] = u32::from(base);
                let original = caller_lease
                    .function(FunctionRef::new(target as usize))
                    .ok_or(Fault::InvalidEntry)?;
                inputs = original
                    .boundary
                    .as_ref()
                    .ok_or(Fault::InvalidEntry)?
                    .parameters();
            }
            grouped_result = result.is_some();
        }
        let target = if instruction.opcode() == Opcode::CallDirect {
            ScriptCall::direct(self.image, FunctionRef::new(target as usize))
                .ok_or(Fault::InvalidEntry)?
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
            let roots = target.body.ref_param_count - inputs.len()
                + inputs.iter().filter(|shape| shape.has_root()).count();
            let count = target.body.scalar_param_count
                + inputs.iter().map(|shape| shape.width()).sum::<usize>();
            // SAFETY: the original lease owns the verified scalar snapshot.
            unsafe {
                self.stage_snapshot(
                    args,
                    &handoff,
                    roots,
                    count,
                    if grouped_result {
                        ResultSlot::Unit
                    } else {
                        result
                    },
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
        let reuse = !inputs.is_empty()
            && target
                .body
                .boundary
                .as_deref()
                .is_some_and(|b| b.parameters() == inputs)
            && self
                .select_native_entry(
                    target.retained.as_ref().unwrap_or(&self.image.code),
                    target.index,
                )
                .is_some();
        if !reuse && !inputs.is_empty() {
            let [refs, scalars] = handoff.argument_bases();
            self.materialize_arguments(
                inputs,
                refs + target.body.ref_param_count - inputs.len(),
                scalars + target.body.scalar_param_count,
            )?;
        }
        let reserved = handoff.reserve_entry(
            self.scratch,
            target,
            ReturnTo::Caller(result),
            self.limits,
            reuse,
        )?;
        self.check_reserved_call_stack(&reserved, true)?;
        reserved.enter(self.scratch, &self.image.code);
        self.finish_callback(floor, caller, site, result, origin)
            .map(Some)
    }

    // Keep callback and receiver selection off direct/exact script admission.
    #[inline(never)]
    fn call_dynamic_from_jit(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        instruction: PreparedInstruction,
        site: Option<Action>,
        origin: &mut FaultOrigin,
    ) -> Result<Reply, Fault> {
        match instruction.opcode() {
            Opcode::CallClosure => {
                self.check_cancel()?;
                let floor = self.scratch.frames.len();
                self.call_closure(caller_body, &instruction, true)?;
                let result = instruction
                    .extension()
                    .closure_result()
                    .ok_or(Fault::InvalidEntry)?;
                self.finish_callback(floor, caller, site, result, origin)
            }
            Opcode::CallInterface => {
                let floor = self.scratch.frames.len();
                match self.call_interface(caller, &instruction, InterfaceMode::Native)? {
                    InterfaceDispatch::CompletedNative(result) => self.callback_reply(
                        caller,
                        site,
                        result,
                        self.completed_jit_call(caller, result),
                    ),
                    InterfaceDispatch::Script => {
                        let result = instruction
                            .extension()
                            .interface_result()
                            .ok_or(Fault::InvalidEntry)?;
                        self.finish_callback(floor, caller, site, result, origin)
                    }
                    InterfaceDispatch::InBatch => {
                        unreachable!("native calls cannot batch VM frames")
                    }
                }
            }
            _ => Err(Fault::InvalidEntry),
        }
    }

    // Keep a complete physical result when both admissions agree. On
    // a lease change, a managed consumer or a declined machine entry,
    // the canonical return goes through the ordinary root bank.
    fn finish_callback(
        &mut self,
        floor: usize,
        caller: CallFrame,
        site: Option<Action>,
        result: ResultSlot,
        origin: &mut FaultOrigin,
    ) -> Result<Reply, Fault> {
        let child = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        if let Some(Action::Call {
            result: Some((_, shape)),
            ..
        }) = site
            && self.body(child).native_result() == Some(shape)
            && self
                .select_native_entry(self.frame_lease(child), child.body)
                .is_some()
            && self.native_enabled(true)
        {
            let Some(Reply::Components(parts)) = self.invoke_machine_entry(origin)? else {
                return Err(Fault::InvalidEntry);
            };
            let completed = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
            self.finish_components(completed, parts)?;
            return Ok(Reply::Components(parts));
        }
        let value = self.finish_jit_child(floor, origin)?;
        self.callback_reply(caller, site, result, value)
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
