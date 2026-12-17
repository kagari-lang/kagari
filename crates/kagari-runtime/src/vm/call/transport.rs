//! A direct caller pins its own argument and result placement. A managed
//! consumer or a newer implementation can require a different carrier.
//! Only that edge converts, after selecting the current body.

use kagari_bytecode::word::{
    Opcode, ResultSlot,
    read::{Dispatch, PreparedInstruction},
};
use kagari_exec::{ids::FunctionRef, layout::transport::ScalarPair};

use super::{CallHandoff, ScriptCall};
use crate::{
    code::PreparedFunc,
    heap::GcSlot,
    vm::{CallFrame, Execution, Fault, ReturnTo, Returned},
};

impl Execution<'_> {
    /// The ordinary scalar prefix keeps its order. A split ingress appends
    /// one pair per reference parameter, in the original reference order.
    #[inline(never)]
    pub(in crate::vm) fn admit_adapted_direct(
        &mut self,
        mut handoff: CallHandoff,
        original: &PreparedFunc,
        target: ScriptCall<'_, '_>,
        instruction: &PreparedInstruction,
        from_native: bool,
    ) -> Result<CallFrame, Fault> {
        let current = target.body;
        let result = instruction.direct_result().ok_or(Fault::InvalidEntry)?;
        let mut before = original.pair_params();
        let mut inputs = [original.ref_param_count, original.scalar_param_count];
        if instruction.dispatch == Dispatch::SplitDirect {
            // This site already uses managed arguments, even in its own
            // image. The current generation may now accept them directly.
            if before.is_empty() {
                return Err(Fault::InvalidEntry);
            }
            inputs = [before.len(), inputs[1] - 2 * before.len()];
            before = &[];
        }
        let after = current.pair_params();
        if before.is_empty() == after.is_empty() {
            return self.admit_script_call(handoff, target, result, from_native);
        }

        // An absent window has no meaningful base. Use the beginning of
        // that outgoing bank when the new implementation needs it.
        let [refs, scalars] = handoff.arguments;
        if before.is_empty() {
            if inputs[0] != after.len() || inputs[1] + 2 * after.len() != current.scalar_param_count
            {
                return Err(Fault::InvalidEntry);
            }
            if inputs[1] == 0 {
                handoff.arguments[1] = handoff.outgoing[1];
            }
        } else {
            if current.ref_param_count != before.len()
                || current.scalar_param_count + 2 * before.len() != original.scalar_param_count
            {
                return Err(Fault::InvalidEntry);
            }
            handoff.arguments[0] = handoff.outgoing[0];
        }
        let reserved =
            handoff.reserve(self.scratch, target, ReturnTo::Caller(result), self.limits)?;
        self.check_reserved_call_stack(&reserved, from_native)?;

        if before.is_empty() {
            let dst = reserved.frame.scalar_base as usize + inputs[1];
            let end = self.scratch.scalars.len();
            self.scratch.scalars.expose(end.max(dst + 2 * after.len()));
            if let Err(fault) = self.split_arguments(after, refs, dst) {
                self.scratch.scalars.expose(end);
                return Err(fault);
            }
        } else {
            let dst = reserved.frame.ref_base as usize;
            let end = self.scratch.refs.len();
            // The split caller has no reference arguments. Retire unused
            // staged roots before the first allocation, exactly as entry would.
            self.scratch.reset_ref_tail(dst, dst + before.len());
            if let Err(fault) =
                self.box_arguments(before, scalars + current.scalar_param_count, dst)
            {
                self.scratch.reset_ref_tail(dst, end);
                return Err(fault);
            }
        }
        Ok(reserved.enter(self.scratch))
    }

    fn split_arguments(
        &mut self,
        shapes: &[ScalarPair],
        refs: usize,
        dst: usize,
    ) -> Result<(), Fault> {
        for (i, &shape) in shapes.iter().enumerate() {
            self.check_cancel()?;
            let words = self.split_pair(shape, self.scratch.refs[refs + i])?;
            let first = dst + 2 * i;
            self.scratch.scalars[first..first + 2].copy_from_slice(&words);
        }
        Ok(())
    }

    fn box_arguments(
        &mut self,
        shapes: &[ScalarPair],
        src: usize,
        dst: usize,
    ) -> Result<(), Fault> {
        for (i, &shape) in shapes.iter().enumerate() {
            self.check_cancel()?;
            let first = src + 2 * i;
            let words = [self.scratch.scalars[first], self.scratch.scalars[first + 1]];
            // The caller still owns this entire outgoing root window.
            // Publish each result before the next allocation can collect.
            self.scratch.refs[dst + i] = self.box_pair(shape, words)?;
        }
        Ok(())
    }

    /// The callee still owns its live result. Complete any allocation before
    /// writing the caller's first lane or retiring the returning frame.
    pub(super) fn adapt_result(
        &mut self,
        frame: CallFrame,
        caller: CallFrame,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<Returned, Fault> {
        let call = self.body(caller).record(caller.pc);
        if call.opcode() != Opcode::CallDirect || call.direct_result() != Some(result) {
            return Err(Fault::InvalidEntry);
        }
        let slot = FunctionRef::new(call.extension().function_target() as usize);
        let managed = call.dispatch == Dispatch::ManagedDirect;
        let (index, current) = self
            .image
            .code
            .direct_target(slot, managed)
            .ok_or(Fault::InvalidEntry)?;
        if frame.image != 0 || index != frame.body {
            return Err(Fault::InvalidEntry);
        }
        let (_, original) = self
            .frame_lease(caller)
            .direct_target(slot, managed)
            .ok_or(Fault::InvalidEntry)?;
        match (returned, original.pair_result(), current.pair_result()) {
            (Returned::Pair(words), _, Some(shape)) if matches!(result, ResultSlot::Ref(_)) => {
                self.box_pair(shape, words).map(Returned::Ref)
            }
            (Returned::Ref(value), Some(shape), None)
                if caller.image != 0 && matches!(result, ResultSlot::Scalar(_)) =>
            {
                self.split_pair(shape, value).map(Returned::Pair)
            }
            _ => Err(Fault::InvalidEntry),
        }
    }

    pub(in crate::vm) fn box_pair(
        &mut self,
        shape: ScalarPair,
        words: [u64; 2],
    ) -> Result<GcSlot, Fault> {
        if !shape.valid(words) {
            return Err(Fault::InvalidAggregateLayout);
        }
        let tag = u16::try_from(words[0]).map_err(|_| Fault::InvalidAggregateLayout)?;
        self.enum_leaf(tag, shape.has_payload(tag).then_some(words[1]), false)
    }

    fn split_pair(&self, shape: ScalarPair, value: GcSlot) -> Result<[u64; 2], Fault> {
        let mut inline = 0;
        // SAFETY: the verified argument window or returning frame still
        // roots the exact enum. Wide payloads have no direct managed edge.
        let (tag, fields) = unsafe {
            (
                self.heap.layout_tag(value)?,
                self.heap.value_scalars(value, &mut inline)?,
            )
        };
        if fields.len() != usize::from(shape.has_payload(tag)) {
            return Err(Fault::InvalidAggregateLayout);
        }
        let words = [u64::from(tag), fields.first().copied().unwrap_or(0)];
        shape
            .valid(words)
            .then_some(words)
            .ok_or(Fault::InvalidAggregateLayout)
    }
}
