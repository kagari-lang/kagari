//! Synchronous handoff from a suspended native caller.
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{slice, sync::Arc};

use kagari_bytecode::{
    verify::groups::Action,
    word::{Opcode, ResultSlot, read::PreparedInstruction},
};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, PreparedFunc},
    heap::GcSlot,
    native::binding::NativeInvoker,
    vm::{
        CallFrame, Execution, Fault, FaultOrigin, ReturnTo, Returned,
        aggregate::value::Components,
        arrays::Element,
        call::{CallHandoff, CallPrefix, Reply, ScriptCall},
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
                self.check_cancel()?;
                let mut registers = self.scratch.registers(caller);
                let source = base.map_or(instruction.b() as usize, usize::from);
                let NativeInvoker::Buffer(buffer) = &linked.invoker else {
                    return Err(Fault::InvalidEntry);
                };
                let element = result.map_or(source + linked.argument_counts[1], usize::from);
                if buffer.storage.wide().is_none() {
                    return Err(Fault::InvalidEntry);
                }
                let transfer = registers.split_buffer(
                    self.heap,
                    buffer.operation,
                    Element::Wide,
                    [instruction.a() as usize, source, element],
                    self.cancel,
                );
                registers.refs[caller_body.local_refs..].fill(GcSlot::NULL);
                transfer?;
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
            return self
                .call_linked_native(caller, result, linked, handoff)
                .map(Some);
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
        let target = instruction.script_target();
        let mut bases = [instruction.a(), instruction.b()];
        let mut inputs = &[][..];
        let mut grouped_result = false;
        if let Some(Action::Call { base, result }) = site {
            if let Some(base) = base {
                bases[1] = u32::from(base);
                inputs = caller_body
                    .native_inputs(caller.pc)
                    .ok_or(Fault::InvalidEntry)?;
            }
            grouped_result = result.is_some();
        }
        let helper;
        let target = if instruction.opcode() == Opcode::CallDirect {
            ScriptCall::direct(self.image, FunctionRef::new(target as usize))
                .ok_or(Fault::InvalidEntry)?
        } else {
            let index = BodyIndex::new(target);
            helper = caller_lease.child(caller.body, index);
            ScriptCall {
                index,
                body: helper.body(index).ok_or(Fault::InvalidEntry)?,
                retained: Some(Arc::clone(&helper)),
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
                    target.body,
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
        let body = target.body;
        let reserved = handoff.reserve_entry(
            self.scratch,
            target,
            ReturnTo::Caller(result),
            self.limits,
            reuse,
        )?;
        self.check_reserved_call_stack(&reserved, body, true)?;
        reserved.enter(self.scratch, &self.image.code);
        self.finish_callback(floor, site, origin).map(Some)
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
                self.finish_callback(floor, site, origin)
            }
            Opcode::CallInterface => {
                let floor = self.scratch.frames.len();
                match self.call_interface(caller, &instruction, InterfaceMode::Native)? {
                    InterfaceDispatch::CompletedNative(reply) => Ok(reply),
                    InterfaceDispatch::Script => self.finish_callback(floor, site, origin),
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
    // validate the managed return before retiring the supplying frame.
    fn finish_callback(
        &mut self,
        floor: usize,
        site: Option<Action>,
        origin: &mut FaultOrigin,
    ) -> Result<Reply, Fault> {
        let child = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        if let Some(Action::Call {
            result: Some(home), ..
        }) = site
            && let body = self.body(child)
            && body.native_result() == Some(home.layout)
            && self
                .select_native_entry(self.frame_lease(child), child.body, body)
                .is_some()
            && self.native_enabled(true, Some(body))
        {
            let Some(Reply::Components(parts)) = self.invoke_machine_entry(origin, None)? else {
                return Err(Fault::InvalidEntry);
            };
            let completed = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
            self.finish_components(completed, parts)?;
            return Ok(Reply::Components(parts));
        }
        self.finish_jit_child(floor, origin)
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

    #[inline]
    pub(super) fn finish_jit_child(
        &mut self,
        floor: usize,
        origin: &mut FaultOrigin,
    ) -> Result<Reply, Fault> {
        let returned = self.run_sync(floor, origin, None)?;
        let frame = *self.scratch.frames.last().expect("completed callee");
        self.return_to_caller(frame, returned)
    }
}
