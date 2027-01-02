//! Synchronous handoff from a suspended native caller.
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::slice;

use super::boundary::BridgeSink;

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
        native::guard::GuardFloor,
        roots::RootSite,
    },
};

impl Execution<'_> {
    /// `None` signals a verified self-tail restart. A fault leaves the exact
    /// failing frame live for the enclosing execution boundary to diagnose.
    ///
    /// # Safety
    /// The top slot describes the calling entry or projected core, `pc` its
    /// verified call site. `args` is null for banks already staged in Scratch, or
    /// points to a readable canonical snapshot for a scalar-only call.
    /// A machine Guard uses its logical entry mark, not the projected slot.
    pub(in crate::vm) unsafe fn call_from_jit(
        &mut self,
        pc: usize,
        args: *const u64,
        origin: &mut FaultOrigin,
        guard_floor: Option<GuardFloor>,
        descendant: bool,
    ) -> Result<Option<Reply>, Fault> {
        let caller = *self.scratch.frames.last().expect("native caller");
        // Only retained callers need a separate owner across reentry.
        // The active image outlives this invocation.
        let retained;
        let caller_lease = if caller.image == 0 {
            self.image.code.resolved(caller.body)
        } else {
            retained = self.resolved(caller).capture();
            retained.resolved()
        };
        let caller_body = caller_lease.function();
        let caller = self.publish_site(caller_body.exec_pc(pc), RootSite::Suspended);
        let (instruction, site) = caller_body.native_site(caller.pc);
        #[cfg(feature = "jit-dump")]
        {
            jit_metrics::record(|c| c.call_replays += 1);
            jit_metrics::helper(
                caller_lease.descriptors.image_id(),
                caller.body.index(),
                pc,
                instruction.opcode(),
            );
        }
        if instruction.opcode() == Opcode::CallNative {
            let ext = instruction.extension();
            let linked = self.image.native_call(ext.function_target());
            if let Some(Action::BufferGroup { base, result }) = site {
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
                let element = result.map_or(source + linked.argument_counts[1], |home| {
                    usize::from(home.first)
                });
                let layout =
                    Element::split(&self.image.code.descriptors.storage_layouts, buffer.storage)
                        .ok_or(Fault::InvalidEntry)?;
                if result.is_some_and(|home| {
                    home.layout.has_root() || home.layout.width() != layout.words()
                }) {
                    return Err(Fault::InvalidEntry);
                }
                let transfer = registers.split_buffer(
                    self.heap,
                    buffer.operation,
                    layout,
                    [instruction.a() as usize, source, element],
                    self.cancel,
                );
                registers.refs[caller_body.local_refs..].fill(GcSlot::NULL);
                transfer?;
                return Ok(Some(match result {
                    Some(home) => Reply::Components(
                        Components::read(home.layout, &registers.scalars[element..], || {
                            GcSlot::NULL
                        })
                        .ok_or(Fault::InvalidEntry)?,
                    ),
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
                .call_linked_native_at(caller, result, linked, handoff, guard_floor)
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
                .call_dynamic_from_jit(caller, caller_body, instruction, origin, guard_floor)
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
            helper = caller_lease.child(index);
            ScriptCall {
                index,
                body: helper.body.function(),
                retained: Some(helper.clone()),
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
                .restart_self_tail(caller, caller_body, target.index, bases[1], descendant)
                .is_some()
        {
            return Ok(None);
        }
        let sink = BridgeSink::new(self.scratch, caller, caller_body, result);
        let body = target.body;
        let native = !inputs.is_empty()
            && self
                .select_native_entry(target.retained.as_ref(), target.index, body)
                .is_some();
        let reuse = native
            && body
                .boundary
                .as_deref()
                .is_some_and(|b| b.parameters() == inputs);
        let vm_inputs = if !reuse && !inputs.is_empty() {
            self.adapt_arguments(inputs, body, handoff.argument_bases(), native)?
        } else {
            None
        };
        let reserved = handoff.reserve_entry(
            self.scratch,
            target,
            ReturnTo::Caller(result),
            self.limits,
            reuse,
        )?;
        self.check_reserved_call_stack(&reserved, body, true)?;
        let child = reserved.enter(self.scratch, Some(caller_body), body);
        if let Some(inputs) = vm_inputs {
            inputs.bind(self.scratch, child);
        }
        self.finish_jit_child(sink, origin).map(Some)
    }

    // Keep callback and receiver selection off direct/exact script admission.
    #[inline(never)]
    fn call_dynamic_from_jit(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        instruction: PreparedInstruction,
        origin: &mut FaultOrigin,
        guard_floor: Option<GuardFloor>,
    ) -> Result<Reply, Fault> {
        match instruction.opcode() {
            Opcode::CallClosure => {
                self.check_cancel()?;
                let result = instruction
                    .extension()
                    .closure_result()
                    .ok_or(Fault::InvalidEntry)?;
                let sink = BridgeSink::new(self.scratch, caller, caller_body, result);
                self.call_closure(caller_body, &instruction, true)?;
                self.finish_jit_child(sink, origin)
            }
            Opcode::CallInterface => {
                let result = instruction
                    .extension()
                    .interface_result()
                    .ok_or(Fault::InvalidEntry)?;
                let sink = BridgeSink::new(self.scratch, caller, caller_body, result);
                match self.call_interface(
                    caller,
                    caller_body,
                    &instruction,
                    InterfaceMode::Native(guard_floor),
                )? {
                    InterfaceDispatch::CompletedNative(reply) => Ok(reply),
                    InterfaceDispatch::Script => self.finish_jit_child(sink, origin),
                    InterfaceDispatch::InBatch(_) => {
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

    #[inline]
    fn finish_jit_child(
        &mut self,
        sink: BridgeSink<'_>,
        origin: &mut FaultOrigin,
    ) -> Result<Reply, Fault> {
        let returned = self.run_reply(sink.floor, origin, None, sink.layout())?;
        self.return_reply(sink, returned)
    }
}
