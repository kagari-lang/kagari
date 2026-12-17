use std::{ops::Range, sync::Arc};

use kagari_bytecode::word::{Opcode, ResultSlot, read::PreparedInstruction};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    inline::{Input, MAX_STEPS, Right, Step},
};
use kagari_types::arithmetic::{IntegerBinaryOp, OverflowPolicy, i32_binary};

use crate::{
    code::{
        BodyIndex, CodeLease, ExecPc, PreparedFunc, ProgramImage,
        aggregate::field_operand,
        inline::{InlineAction, Operand, Value as InlineValue},
    },
    heap::{GcHeap, GcSlot, InterfaceReceiver},
};

use super::{
    CallFrame, Execution, Fault, NATIVE_WINDOW, ReturnTo, Returned, RuntimeLimits, Scratch,
    TAIL_ELIDED_BIT, jit::check_native_call_stack, scratch::Registers,
};

/// Ownership transfer for both overlapping banks. The caller retains its locals;
/// the outgoing area is consumed at admission and restored, cleared of refs,
/// before resuming the caller. The caller PC stays parked until return.
pub(super) struct CallHandoff {
    outgoing: [usize; 2],
    arguments: [usize; 2],
    caller_ends: [usize; 2],
    /// Component locals separate the Compact argument cells from their
    /// additional staged words. Keep this range intact on every exit.
    component_roots: Option<[usize; 2]>,
}

pub(super) struct Captures<'a> {
    pub(super) refs: &'a [GcSlot],
    pub(super) scalars: &'a [u64],
}

pub(super) enum CallPrefix<'a> {
    None,
    Closure(Captures<'a>),
    Future(Captures<'a>),
    Interface(InterfaceReceiver),
}

impl CallPrefix<'_> {
    #[inline]
    fn banks(&self) -> (&[GcSlot], &[u64]) {
        match self {
            CallPrefix::None => (&[], &[]),
            CallPrefix::Closure(captures) | CallPrefix::Future(captures) => {
                (captures.refs, captures.scalars)
            }
            CallPrefix::Interface(receiver) => receiver.banks(),
        }
    }
}

pub(super) struct ScriptCall<'body, 'prefix> {
    pub(super) index: BodyIndex,
    pub(super) body: &'body PreparedFunc,
    pub(super) retained: Option<Arc<CodeLease>>,
    pub(super) prefix: CallPrefix<'prefix>,
}

impl<'body> ScriptCall<'body, '_> {
    /// Ordinary calls always select the current body, including in a retained caller.
    #[inline]
    pub(super) fn direct(image: &'body ProgramImage, slot: FunctionRef) -> Option<Self> {
        let (index, body) = image.code.direct_target(slot)?;
        Some(Self {
            index,
            body,
            retained: None,
            prefix: CallPrefix::None,
        })
    }
}

impl Execution<'_> {
    pub(super) fn call_helper(
        &mut self,
        caller: CallFrame,
        index: BodyIndex,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<(), Fault> {
        let handoff = self.call_handoff(caller, bases);
        let lease = Arc::clone(self.frame_lease(caller));
        let body = lease.body(index).expect("verified exact helper target");
        self.admit_script_call(
            handoff,
            ScriptCall {
                index,
                body,
                retained: (caller.image != 0).then(|| Arc::clone(&lease)),
                prefix: CallPrefix::None,
            },
            result,
            false,
        )?;
        Ok(())
    }

    pub(super) fn admit_script_call(
        &mut self,
        handoff: CallHandoff,
        target: ScriptCall<'_, '_>,
        result: ResultSlot,
        from_native: bool,
    ) -> Result<CallFrame, Fault> {
        let reserved =
            handoff.reserve(self.scratch, target, ReturnTo::Caller(result), self.limits)?;
        self.check_reserved_call_stack(&reserved, from_native)?;
        Ok(reserved.enter(self.scratch, &self.image.code))
    }

    /// Check without collecting or committing any part of the reserved call.
    pub(super) fn check_reserved_call_stack(
        &self,
        reserved: &ReservedCall<'_>,
        from_native: bool,
    ) -> Result<(), Fault> {
        let lease = reserved.retained.as_deref().unwrap_or(&self.image.code);
        let frame = reserved.frame;
        let bound = self
            .select_native_entry(lease, frame.body)
            // At least one legal implementation must fit. The drive
            // rechecks actual headroom before choosing its implementation.
            .map(|(selected, private)| {
                let entry = selected.entry;
                let general = entry.select(false).stack_bytes();
                if private && frame.image == 0 {
                    general.min(entry.select(true).stack_bytes())
                } else {
                    general
                }
            });
        // A native caller needs room for a nested Rust drive even for an interpreted target.
        if let Some(bytes) = bound.or(from_native.then_some(0)) {
            check_native_call_stack(bytes)?;
        }
        Ok(())
    }

    /// Restart a certified scalar-only tail site in the active body.
    #[inline]
    pub(super) fn restart_self_tail(
        &mut self,
        caller: CallFrame,
        body: &PreparedFunc,
        target: BodyIndex,
        outgoing: u32,
    ) -> Option<ExecPc> {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return None;
        }
        if caller.image != 0 || target != caller.body || !caller.plain_caller_return() {
            return None;
        }
        debug_assert_eq!(body.bank_extents[0], 0);
        let base = caller.scalar_base as usize;
        let start = base + outgoing as usize;
        let count = body.scalar_param_count;
        if count != 0 {
            // Outgoing slots already contain the parallel argument snapshot.
            self.scratch.scalars.copy_within(start..start + count, base);
        }
        let frame = self.scratch.frames.last_mut().expect("active tail frame");
        frame.pc = body.entry_pc;
        frame.destination |= TAIL_ELIDED_BIT;
        Some(body.entry_pc)
    }

    #[inline]
    pub(super) fn call_handoff(&self, caller: CallFrame, bases: [u32; 2]) -> CallHandoff {
        CallHandoff::new(self.body(caller), caller, bases)
    }

    /// VM call results stay in the admitted banks. No slot, root or lease
    /// changes ownership until both layouts agree. A differing layout goes
    /// through the managed boundary while the original frame is intact.
    #[inline]
    pub(super) fn return_local(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        record: &PreparedInstruction,
    ) -> bool {
        let ReturnTo::Caller(dst) = frame.destination() else {
            return false;
        };
        let stack = &mut self.scratch;
        let caller = stack.frames[stack.frames.len() - 2];
        if caller.native_window() {
            return false;
        }
        let target = caller
            .lease(&self.image.code, &stack.images)
            .body(caller.body)
            .expect("linked caller");
        let src = record.a() as usize;
        match (record.opcode(), dst) {
            (Opcode::ReturnUnit, ResultSlot::Unit) => {}
            (Opcode::ReturnScalar, ResultSlot::Scalar(slot)) => {
                stack.scalars[caller.scalar_base as usize + slot as usize] =
                    stack.scalars[frame.scalar_base as usize + src];
            }
            (Opcode::ReturnRef, ResultSlot::Ref(slot)) => {
                let from = body.values.as_ref().and_then(|m| m.home(src));
                let to = target.values.as_ref().and_then(|m| m.home(slot as usize));
                match (from, to) {
                    (Some(from), Some(to))
                        if Arc::ptr_eq(&from.layout, &to.layout) || from.layout == to.layout =>
                    {
                        Registers {
                            refs: &mut stack.refs,
                            scalars: &mut stack.scalars,
                        }
                        .copy_value(
                            frame.absolute(from.start),
                            caller.absolute(to.start),
                            from.layout.width,
                        );
                    }
                    (None, None) => {
                        stack.refs[caller.ref_base as usize + slot as usize] =
                            stack.refs[frame.ref_base as usize + src];
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        if !frame.plain_caller_return() {
            self.release_guards_above(self.scratch.frames.len() - 1);
        }
        self.retire_child(frame, caller);
        true
    }

    /// Publish a canonical result while the child and its lease are live.
    pub(super) fn return_to_caller(
        &mut self,
        frame: CallFrame,
        returned: Returned,
    ) -> Result<Returned, Fault> {
        let destination = frame.destination();
        if !frame.plain_caller_return() {
            self.release_guards_above(self.scratch.frames.len() - 1);
        }
        let caller = self.scratch.frames[self.scratch.frames.len() - 2];
        match destination {
            ReturnTo::Static(slot) => self.finish_static(slot, returned)?,
            ReturnTo::Caller(result) => match (result, returned) {
                (ResultSlot::Unit, Returned::Unit) => {}
                (ResultSlot::Scalar(slot), Returned::Scalar(bits)) => {
                    self.scratch.scalars[caller.scalar_base as usize + slot as usize] = bits;
                }
                (ResultSlot::Ref(slot), Returned::Ref(root)) => self.scratch.receive_result(
                    self.heap,
                    &self.image.code,
                    caller,
                    slot as usize,
                    root,
                )?,
                _ => return Err(Fault::InvalidEntry),
            },
        }
        self.retire_child(frame, caller);
        Ok(returned)
    }

    #[inline(always)]
    pub(super) fn retire_child(&mut self, frame: CallFrame, caller: CallFrame) {
        self.scratch.frames.pop();
        if frame.image != 0 {
            debug_assert_eq!(frame.image as usize, self.scratch.images.len());
            self.scratch.images.pop();
        }
        self.call_handoff(caller, [0, 0])
            .restore_child(self.scratch);
        // A completed initializer retries its parked static access.
        if let ReturnTo::Caller(_) = frame.destination() {
            self.publish_pc(caller.pc.next());
        }
    }
}

// Callers supply a verified field operation from the selected callee
// and its corresponding live, rooted receiver. No safepoint on this path.
#[inline]
fn scalar_field(heap: &GcHeap, receiver: GcSlot, op: &PreparedInstruction) -> Option<u64> {
    let (_, offset) = field_operand(op);
    // SAFETY: the checked receiver is rooted in the outgoing bank or
    // dynamic prefix for the complete duration of this shared borrow.
    let (_, fields) = unsafe { heap.fields(receiver, None) }?;
    fields.get(offset).copied()
}

impl CallHandoff {
    // The caller owns the staged windows until success. A setter commits
    // only its terminal store, after every check. A conditional exit never
    // writes memory. On a miss the original body owns the whole execution.
    #[inline(never)]
    pub(super) fn try_unit(
        &self,
        scratch: &mut Scratch,
        heap: &mut GcHeap,
        body: &PreparedFunc,
    ) -> Option<()> {
        let ([refs, scalars], _) = self.placement(body, &CallPrefix::None);
        let first = body.record(body.entry_pc);
        match *body.inline_action.as_ref()? {
            InlineAction::Store => {
                let mut registers = Registers {
                    refs: &mut scratch.refs[refs..],
                    scalars: &mut scratch.scalars[scalars..],
                };
                if !registers.try_field(first, heap) {
                    return None;
                }
            }
            InlineAction::Conditional {
                constant,
                operation,
                expected,
            } => {
                let object = scratch.refs[refs + first.a() as usize];
                let left = scalar_field(heap, object, first)?;
                let right = body.constant_bits(constant)?;
                let cond = body.evaluate_numeric(operation, left, right).ok()?;
                if (cond != 0) != expected {
                    return None;
                }
            }
            InlineAction::Scalar { .. } => return None,
        }
        self.clear_arguments(scratch);
        Some(())
    }

    /// On a miss the inputs and caller are intact. Let ordinary admission
    /// grow the banks or report storage exhaustion. A failed checked
    /// operation commits nothing and gets its exact location in the callee.
    #[inline]
    pub(super) fn try_inline(
        &self,
        scratch: &mut Scratch,
        heap: &GcHeap,
        body: &PreparedFunc,
        prefix: &CallPrefix<'_>,
    ) -> Option<u64> {
        let InlineAction::Scalar { value, depth } = body.inline_action.as_ref()? else {
            return None;
        };
        if EXECUTION_CANCELLATION && *depth > 1 {
            return None;
        }
        let ([refs, scalars], _) = self.placement(body, prefix);
        let (edges, values) = prefix.banks();
        let bits = |slot: u16| {
            let slot = usize::from(slot);
            values
                .get(slot)
                .copied()
                .unwrap_or_else(|| scratch.scalars[scalars + (slot - values.len())])
        };
        let value = match *value {
            InlineValue::Param(i) => bits(i),
            InlineValue::Constant(value) => value,
            InlineValue::Add { lhs, rhs, subtract } => {
                let left = bits(lhs) as i32;
                let right = match rhs {
                    Operand::Param(i) => bits(i) as i32,
                    Operand::Immediate(n) => n,
                };
                let op = if subtract {
                    IntegerBinaryOp::Sub
                } else {
                    IntegerBinaryOp::Add
                };
                i32_binary(op, left, right, body.overflow).ok()? as u64
            }
            InlineValue::Sequence { ref steps, result } => {
                evaluate(steps, result, bits, body.overflow)?
            }
            InlineValue::Choice {
                condition,
                ref arms,
            } => {
                let (steps, result) = arms[usize::from(bits(condition) != 0)].computation()?;
                evaluate(steps, result, bits, body.overflow)?
            }
            InlineValue::Field(ordinal) => {
                let operation = &body.suffix(body.entry_pc)[usize::from(ordinal)];
                let slot = operation.a() as usize;
                let object = edges
                    .get(slot)
                    .copied()
                    .unwrap_or_else(|| scratch.refs[refs + (slot - edges.len())]);
                scalar_field(heap, object, operation)?
            }
        };
        self.clear_arguments(scratch);
        Some(value)
    }

    /// The transfer out of `caller`, whose running body is `from`.
    #[inline]
    pub(super) fn new(from: &PreparedFunc, caller: CallFrame, bases: [u32; 2]) -> Self {
        let r = caller.ref_base as usize;
        let s = caller.scalar_base as usize;
        let native = caller.native_window();
        let locals = if native {
            from.native_locals()
        } else {
            from.local_scalars
        };
        let extent = from.frame_extent(native);
        let component_roots = if native {
            None
        } else {
            from.values
                .as_ref()
                .map(|map| [r + map.wire[0], r + map.locals.roots])
        };
        let outgoing = [r + from.local_refs, s + locals];
        Self {
            outgoing,
            arguments: [r + bases[0] as usize, s + bases[1] as usize],
            caller_ends: [r + extent[0], s + extent[1]],
            component_roots,
        }
    }

    pub(super) fn entry() -> Self {
        Self {
            outgoing: [0, 0],
            arguments: [0, 0],
            caller_ends: [0, 0],
            component_roots: None,
        }
    }

    #[inline]
    fn placement(&self, body: &PreparedFunc, prefix: &CallPrefix<'_>) -> ([usize; 2], [usize; 2]) {
        let mut users = [body.ref_param_count, body.scalar_param_count];
        match prefix {
            CallPrefix::Interface(InterfaceReceiver::Ref(_)) => users[0] -= 1,
            CallPrefix::Interface(InterfaceReceiver::Scalar(_)) => users[1] -= 1,
            CallPrefix::Future(_) => users = [0, 0],
            CallPrefix::None | CallPrefix::Closure(_) => {}
        }
        // Empty wire windows need not point into the outgoing area.
        let base = |bank: usize| {
            if users[bank] == 0 {
                self.outgoing[bank]
            } else {
                self.arguments[bank]
            }
        };
        ([base(0), base(1)], users)
    }

    /// Direct calls share one placement and admission proof. Captures
    /// are prepended at the user-window base by the native caller.
    #[inline]
    pub(super) fn direct_frame(
        &self,
        scratch: &Scratch,
        index: BodyIndex,
        body: &PreparedFunc,
        result: ResultSlot,
        native: bool,
    ) -> Option<(CallFrame, [usize; 2], Range<usize>)> {
        let ([mut refs, mut scalars], _) = self.placement(body, &CallPrefix::None);
        let [extent_refs, extent] = body.frame_extent(native);
        if native {
            if let Some(layout) = &body.boundary {
                if layout.words != 0 {
                    scalars = self.arguments[1];
                }
                if !layout.inputs.is_empty()
                    && !layout.inputs[0].has_root()
                    && body.ref_param_count == layout.inputs.len()
                {
                    refs = self.outgoing[0];
                }
            }
        } else if self.component_roots.is_some() {
            [refs, scalars] = self.caller_ends;
        }
        let ends = [refs + extent_refs, scalars + extent];
        if !scratch.fits_active(ends, 1) {
            return None;
        }
        // Admission bounds the ends, and hence both bases, by u32::MAX.
        let frame = CallFrame {
            body: index,
            pc: body.entry_pc,
            ref_base: refs as u32,
            scalar_base: scalars as u32,
            image: 0,
            destination: CallFrame::to_caller(result) | if native { NATIVE_WINDOW } else { 0 },
        };
        Some((frame, ends, self.outgoing[0]..refs))
    }

    /// The VM has staged only the arguments. Initialize the remaining slots.
    #[inline]
    pub(super) fn try_enter_direct(
        &self,
        scratch: &mut Scratch,
        index: BodyIndex,
        body: &PreparedFunc,
        result: ResultSlot,
        active: &Arc<CodeLease>,
    ) -> Option<CallFrame> {
        let (frame, ends, skipped) = self.direct_frame(scratch, index, body, result, false)?;
        let call = ReservedCall {
            frame,
            ends,
            ref_outgoing: skipped.start,
            users: [body.ref_param_count, body.scalar_param_count],
            prefix: CallPrefix::None,
            retained: None,
            source: self.component_roots.map(|_| self.arguments),
        };
        Some(call.enter(scratch, active))
    }

    /// Commit only if the current image and existing storage can admit the call.
    #[inline]
    pub(super) fn try_enter_active(
        self,
        scratch: &mut Scratch,
        heap: &GcHeap,
        target: ScriptCall<'_, '_>,
        result: ResultSlot,
        active: &Arc<CodeLease>,
    ) -> Option<()> {
        if target.retained.is_some() {
            return None;
        }
        if let ResultSlot::Scalar(dst) = result
            && let Some(bits) = self.try_inline(scratch, heap, target.body, &target.prefix)
        {
            let caller = scratch.frames.last_mut().expect("active dynamic caller");
            scratch.scalars[caller.scalar_base as usize + dst as usize] = bits;
            caller.pc = caller.pc.next();
            return Some(());
        }
        let (mut bases, users) = self.placement(target.body, &target.prefix);
        if self.component_roots.is_some() {
            bases = self.caller_ends;
        }
        let [refs, scalars] = bases;
        let frame = CallFrame {
            body: target.index,
            pc: target.body.entry_pc,
            ref_base: u32::try_from(refs).ok()?,
            scalar_base: u32::try_from(scalars).ok()?,
            image: 0,
            destination: CallFrame::to_caller(result),
        };
        let ends = frame.checked_bank_ends(target.body)?;
        if !scratch.fits_active(ends, 1) {
            return None;
        }
        ReservedCall {
            frame,
            ends,
            ref_outgoing: self.outgoing[0],
            users,
            prefix: target.prefix,
            retained: None,
            source: self.component_roots.map(|_| self.arguments),
        }
        .enter(scratch, active);
        Some(())
    }

    /// Reserve both banks, the frame, and any exact lease without consuming
    /// staged arguments. Only spare capacity can change on failure.
    #[inline]
    pub(super) fn reserve<'a>(
        self,
        scratch: &mut Scratch,
        target: ScriptCall<'_, 'a>,
        destination: ReturnTo,
        limits: RuntimeLimits,
    ) -> Result<ReservedCall<'a>, Fault> {
        self.reserve_entry(scratch, target, destination, limits, false)
    }

    /// A selected machine entry may consume the caller's checked component
    /// window directly. A VM frame is always admitted with declared arities.
    pub(super) fn reserve_entry<'a>(
        self,
        scratch: &mut Scratch,
        target: ScriptCall<'_, 'a>,
        destination: ReturnTo,
        limits: RuntimeLimits,
        native: bool,
    ) -> Result<ReservedCall<'a>, Fault> {
        let (mut bases, mut users) = self.placement(target.body, &target.prefix);
        if native {
            let layout = target.body.boundary.as_deref().ok_or(Fault::InvalidEntry)?;
            if layout.capture.is_some() || !matches!(target.prefix, CallPrefix::None) {
                return Err(Fault::InvalidEntry);
            }
            users[0] -= layout
                .inputs
                .iter()
                .filter(|shape| !shape.has_root())
                .count();
            users[1] += layout.words;
            bases[1] = self.arguments[1];
            if users[0] == 0 {
                bases[0] = self.outgoing[0];
            }
        }
        if self.component_roots.is_some() {
            bases = self.caller_ends;
        }
        let retain = target.retained.is_some();
        let mut frame = CallFrame::new(
            target.index,
            target.body.entry_pc,
            scratch.image_index(retain)?,
            bases,
            destination,
        )?;
        if native {
            frame.destination |= NATIVE_WINDOW;
        }
        let ends = frame.bank_ends(target.body)?;
        scratch.reserve(ends[0], ends[1], retain, limits)?;
        Ok(ReservedCall {
            frame,
            ends,
            ref_outgoing: self.outgoing[0],
            users,
            prefix: target.prefix,
            retained: target.retained,
            source: self.component_roots.map(|_| self.arguments),
        })
    }

    pub(super) fn stage_interface_receiver(
        mut self,
        scratch: &mut Scratch,
        receiver: InterfaceReceiver,
        arguments: [usize; 2],
        limits: RuntimeLimits,
    ) -> Result<Self, Fault> {
        let bank = usize::from(matches!(receiver, InterfaceReceiver::Scalar(_)));
        // The receiver is an extra argument beyond the verified window.
        // Never splice it into a component home just after that window.
        let base = if self.component_roots.is_some() {
            self.caller_ends[bank]
        } else {
            self.outgoing[bank]
        };
        let user_args = arguments[bank] - 1;
        let end = base
            .checked_add(arguments[bank])
            .ok_or(Fault::StackOverflow)?;
        let mut required = [scratch.refs.len(), scratch.scalars.len()];
        if end > required[bank] {
            required[bank] = end;
            scratch.reserve_chain(required, scratch.frames.len(), scratch.images.len(), limits)?;
            scratch.refs.resize(required[0], GcSlot::NULL);
            scratch.scalars.expose(required[1]);
        }
        let source = self.arguments[bank];
        match receiver {
            InterfaceReceiver::Ref(slot) => {
                stage_receiver(&mut scratch.refs, base, source, user_args, slot)
            }
            InterfaceReceiver::Scalar(bits) => {
                stage_receiver(&mut scratch.scalars, base, source, user_args, bits)
            }
        }
        self.arguments[bank] = base;
        Ok(self)
    }

    pub(super) fn argument_bases(&self) -> [usize; 2] {
        self.arguments
    }

    #[inline]
    fn clear_arguments(&self, scratch: &mut Scratch) {
        if let Some([first, end]) = self.component_roots {
            scratch.refs[self.outgoing[0]..first].fill(GcSlot::NULL);
            scratch.refs[end..self.caller_ends[0]].fill(GcSlot::NULL);
        } else {
            scratch.refs[self.outgoing[0]..].fill(GcSlot::NULL);
        }
    }

    // A native adapter still owns the outgoing window. Script admission
    // already consumed it, so restoring a child never clears it twice.
    pub(super) fn restore(&self, scratch: &mut Scratch) {
        self.restore_child(scratch);
        if self.component_roots.is_some() {
            self.clear_arguments(scratch);
        }
    }

    #[inline(always)]
    fn restore_child(&self, scratch: &mut Scratch) {
        let [refs, scalars] = self.caller_ends;
        debug_assert!(refs <= scratch.refs.capacity());
        debug_assert!(scalars <= scratch.scalars.capacity());
        if self.component_roots.is_some() {
            scratch.refs.truncate(refs);
        } else {
            scratch.reset_ref_tail(self.outgoing[0], refs);
        }
        scratch.scalars.expose(scalars);
    }
}

/// An infallible handoff onto the same scratch, before another stack mutation
/// or safepoint. The caller still owns its original banks until `enter`.
pub(super) struct ReservedCall<'a> {
    source: Option<[usize; 2]>,
    frame: CallFrame,
    ends: [usize; 2],
    ref_outgoing: usize,
    users: [usize; 2],
    prefix: CallPrefix<'a>,
    retained: Option<Arc<CodeLease>>,
}

impl ReservedCall<'_> {
    /// Both absolute extents have already been admitted. The child starts
    /// above the complete caller while we copy the ordinary window and
    /// each declared component span. No allocation or safepoint intervenes.
    #[inline(always)]
    fn copy_arguments(&self, scratch: &mut Scratch, active: &Arc<CodeLease>, source: [usize; 2]) {
        let refs = self.frame.ref_base as usize;
        let scalars = self.frame.scalar_base as usize;
        scratch.reset_ref_tail(refs, self.ends[0]);
        scratch.scalars.expose(self.ends[1]);
        let caller = *scratch.frames.last().expect("argument owner");
        let parent = caller.lease(active, &scratch.images);
        let from = parent.body(caller.body).expect("caller");
        let storage = from.values.as_deref().expect("component window");
        let child = self.retained.as_ref().unwrap_or(active);
        let to = child.body(self.frame.body).expect("admitted target");
        for i in 0..self.users[0] {
            scratch.refs[refs + i] = scratch.refs[source[0] + i];
        }
        for i in 0..self.users[1] {
            scratch.scalars[scalars + i] = scratch.scalars[source[1] + i];
        }
        let prefix = self.prefix.banks().0.len();
        let r = caller.ref_base as usize;
        if let Some(target) = to.values.as_deref() {
            for &arg in &target.inputs {
                let slot = usize::from(arg);
                if slot < prefix || slot >= prefix + self.users[0] {
                    continue;
                }
                let input = source[0] + slot - prefix;
                if !scratch.refs[input].is_null() {
                    continue;
                }
                let src = storage.stage(input - r).start;
                let home = target.home(slot).expect("parameter");
                Registers {
                    refs: &mut scratch.refs,
                    scalars: &mut scratch.scalars,
                }
                .copy_value(
                    caller.absolute(src),
                    self.frame.absolute(home.start),
                    home.layout.width,
                );
            }
        }
        scratch.refs[self.ref_outgoing..r + storage.wire[0]].fill(GcSlot::NULL);
        scratch.refs[r + storage.locals.roots..r + storage.extent[0]].fill(GcSlot::NULL);
    }

    #[inline(always)]
    pub(super) fn enter(self, scratch: &mut Scratch, active: &Arc<CodeLease>) -> CallFrame {
        let [refs, scalars] = self.ends;
        let ref_base = self.frame.ref_base as usize;
        let scalar_base = self.frame.scalar_base as usize;
        let (prefix_refs, prefix_scalars) = self.prefix.banks();
        if let Some(source) = self.source {
            self.copy_arguments(scratch, active, source);
        } else {
            scratch.enter_refs(self.ref_outgoing, ref_base, self.users[0], refs);
            scratch.scalars.expose(scalars);
        }
        bind_prefix(&mut scratch.refs, ref_base, self.users[0], prefix_refs);
        bind_prefix(
            &mut scratch.scalars,
            scalar_base,
            self.users[1],
            prefix_scalars,
        );

        if let Some(lease) = self.retained {
            scratch.images.push(lease);
        }
        scratch.frames.push(self.frame);
        self.frame
    }
}

fn stage_receiver<T: Copy>(slots: &mut [T], base: usize, source: usize, args: usize, receiver: T) {
    // A zero-length wire window need not point into the outgoing bank.
    if args != 0 {
        slots.copy_within(source..source + args, base + 1);
    }
    slots[base] = receiver;
}

fn bind_prefix<T: Copy>(bank: &mut [T], base: usize, users: usize, captures: &[T]) {
    if !captures.is_empty() {
        let end = base + captures.len();
        bank.copy_within(base..base + users, end);
        bank[base..end].copy_from_slice(captures);
    }
}

/// A numeric failure is a miss. The actual callee supplies the diagnostic.
#[inline(never)]
fn evaluate(
    steps: &[Step],
    result: Input,
    argument: impl Fn(u16) -> u64,
    overflow: OverflowPolicy,
) -> Option<u64> {
    let mut values = [0; MAX_STEPS];
    let read = |input, values: &[u64; MAX_STEPS]| match input {
        Input::Param(i) => argument(i),
        Input::Step(i) => values[usize::from(i)],
    };
    for (i, &step) in steps.iter().enumerate() {
        values[i] = match step {
            Step::Constant { bits, .. } => bits,
            Step::Numeric { op, lhs, rhs } => {
                let right = match rhs {
                    Some(Right::Input(input)) => read(input, &values),
                    Some(Right::Immediate(n)) => n as u64,
                    None => 0,
                };
                op.evaluate(read(lhs, &values), right, overflow).ok()?
            }
        };
    }
    Some(read(result, &values))
}
