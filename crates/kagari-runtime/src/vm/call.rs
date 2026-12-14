use std::{ops::Range, sync::Arc};

use kagari_bytecode::word::{ResultSlot, read::PreparedInstruction};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    inline::{Input, MAX_STEPS, Right, Step},
};
use kagari_types::arithmetic::{IntegerBinaryOp, OverflowPolicy, i32_binary};

use crate::{
    code::{
        BodyIndex, CodeLease, ExecPc, InlineAction, PreparedFunc,
        aggregate::field_operand,
        inline::{Operand, Value as InlineValue},
    },
    heap::{GcHeap, GcSlot, InterfaceReceiver},
};

use super::{
    CallFrame, Execution, Fault, ReturnTo, Returned, RuntimeLimits, Scratch, TAIL_ELIDED_BIT,
    jit::check_native_call_stack, scratch::Registers,
};

/// Ownership transfer for both overlapping banks. The caller retains its locals;
/// the outgoing area is consumed at admission and restored, cleared of refs,
/// before exposing a return value. The caller PC stays parked until return.
pub(super) struct CallHandoff {
    outgoing: [usize; 2],
    arguments: [usize; 2],
    caller_ends: [usize; 2],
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

    /// Enter the current body of `slot` for an ordinary call from `caller`.
    #[inline]
    pub(super) fn call(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        slot: FunctionRef,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<CallFrame, Fault> {
        // Ordinary calls select current code even in a retained frame.
        let index = self
            .image
            .body_index(slot)
            .expect("linked current dispatch");
        let body = self.image.code.body(index).expect("linked direct target");
        self.admit_script_call(
            CallHandoff::new(caller_body, caller, bases),
            ScriptCall {
                index,
                body,
                retained: None,
                prefix: CallPrefix::None,
            },
            result,
            false,
        )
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
        Ok(reserved.enter(self.scratch))
    }

    pub(super) fn script_stack_requirement(
        &self,
        lease: &CodeLease,
        index: BodyIndex,
        from_native: bool,
    ) -> Option<usize> {
        let stack_bytes = self
            .select_native_entry(lease, index)
            .map(|(_, entry)| entry.stack_bytes());
        // A native caller needs room for a nested Rust drive even for an interpreted target.
        stack_bytes.or(from_native.then_some(0))
    }

    /// Check without collecting or committing any part of the reserved call.
    pub(super) fn check_reserved_call_stack(
        &self,
        reserved: &ReservedCall<'_>,
        from_native: bool,
    ) -> Result<(), Fault> {
        let lease = reserved.retained.as_deref().unwrap_or(&self.image.code);
        if let Some(bytes) = self.script_stack_requirement(lease, reserved.frame.body, from_native)
        {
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
        slot: FunctionRef,
        outgoing: u32,
    ) -> Option<ExecPc> {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return None;
        }
        if caller.image != 0
            || self.image.body_index(slot) != Some(caller.body)
            || !caller.plain_caller_return()
        {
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

    pub(super) fn call_handoff(&self, caller: CallFrame, bases: [u32; 2]) -> CallHandoff {
        CallHandoff::new(self.body(caller), caller, bases)
    }

    /// Retire `frame` and hand `returned` to its caller. Returns the frame
    /// then on top, whose cursor is the instruction after the call, or the
    /// same static access once its initializer finished and is to be retried.
    pub(super) fn return_to_caller(
        &mut self,
        frame: CallFrame,
        returned: Returned,
    ) -> Result<CallFrame, Fault> {
        let destination = frame.destination();
        if !frame.plain_caller_return() {
            self.release_guards_above(self.scratch.frames.len() - 1);
        }
        if let ReturnTo::Static(slot) = destination {
            self.finish_static(slot, returned)?;
        }
        let caller = self.scratch.frames[self.scratch.frames.len() - 2];
        if let (ReturnTo::Caller(ResultSlot::Ref(slot)), Returned::Ref(value)) =
            (destination, returned)
        {
            // Caller locals precede the overlapping argument window. Publish
            // the reference before retiring the callee's root bank or lease.
            self.scratch.refs[caller.ref_base as usize + slot as usize] = value;
        }
        self.scratch.frames.pop();
        if frame.image != 0 {
            debug_assert_eq!(frame.image as usize, self.scratch.images.len());
            self.scratch.images.pop();
        }
        self.call_handoff(caller, [0, 0]).restore(self.scratch);
        let ReturnTo::Caller(result) = destination else {
            // Retry only the static instruction, with caller locals intact.
            return Ok(caller);
        };
        match (returned, result) {
            (Returned::Unit, ResultSlot::Unit) => {}
            (Returned::Scalar(bits), ResultSlot::Scalar(slot)) => {
                self.scratch.scalars[caller.scalar_base as usize + slot as usize] = bits
            }
            (Returned::Ref(_), ResultSlot::Ref(_)) => {}
            _ => unreachable!("verified return bank"),
        }
        self.publish_pc(caller.pc.next());
        Ok(*self
            .scratch
            .frames
            .last()
            .expect("surviving compact caller"))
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
        limits: RuntimeLimits,
    ) -> Option<()> {
        let ([refs, scalars], _) = self.placement(body, &CallPrefix::None);
        if !scratch.admits(
            [refs + body.bank_extents[0], scalars + body.bank_extents[1]],
            limits,
        ) {
            return None;
        }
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
            InlineAction::Scalar(_) => return None,
        }
        scratch.refs[self.outgoing[0]..].fill(GcSlot::NULL);
        Some(())
    }

    /// On a miss the inputs and caller are intact. Let ordinary admission
    /// grow the banks or report the logical call failure. A failed checked
    /// operation commits nothing and gets its exact location in the callee.
    #[inline]
    pub(super) fn try_inline(
        &self,
        scratch: &mut Scratch,
        heap: &GcHeap,
        body: &PreparedFunc,
        prefix: &CallPrefix<'_>,
        limits: RuntimeLimits,
    ) -> Option<u64> {
        let InlineAction::Scalar(target) = body.inline_action.as_ref()? else {
            return None;
        };
        if EXECUTION_CANCELLATION && target.depth > 1 {
            return None;
        }
        let ([refs, scalars], _) = self.placement(body, prefix);
        let ends = [
            refs.checked_add(target.ends[0] as usize)?,
            scalars.checked_add(target.ends[1] as usize)?,
        ];
        if !scratch.admits_depth(ends, limits, target.depth as usize) {
            return None;
        }
        let (edges, values) = prefix.banks();
        let bits = |slot: u16| {
            let slot = usize::from(slot);
            values
                .get(slot)
                .copied()
                .unwrap_or_else(|| scratch.scalars[scalars + (slot - values.len())])
        };
        let value = match target.value {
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
        scratch.refs[self.outgoing[0]..].fill(GcSlot::NULL);
        Some(value)
    }

    /// The transfer out of `caller`, whose running body is `from`.
    #[inline]
    pub(super) fn new(from: &PreparedFunc, caller: CallFrame, bases: [u32; 2]) -> Self {
        let r = caller.ref_base as usize;
        let s = caller.scalar_base as usize;
        let outgoing = [r + from.local_refs, s + from.local_scalars];
        Self {
            outgoing,
            arguments: [r + bases[0] as usize, s + bases[1] as usize],
            caller_ends: [r + from.bank_extents[0], s + from.bank_extents[1]],
        }
    }

    pub(super) fn entry() -> Self {
        Self {
            outgoing: [0, 0],
            arguments: [0, 0],
            caller_ends: [0, 0],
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
        limits: RuntimeLimits,
    ) -> Option<(CallFrame, [usize; 2], Range<usize>)> {
        let ([refs, scalars], _) = self.placement(body, &CallPrefix::None);
        let ends = [refs + body.bank_extents[0], scalars + body.bank_extents[1]];
        if !scratch.admits(ends, limits) {
            return None;
        }
        // Admission bounds the ends, and hence both bases, by u32::MAX.
        let frame = CallFrame {
            body: index,
            pc: body.entry_pc,
            ref_base: refs as u32,
            scalar_base: scalars as u32,
            image: 0,
            destination: CallFrame::to_caller(result),
        };
        Some((frame, ends, self.outgoing[0]..refs))
    }

    /// The VM has staged only the arguments. Initialize the remaining slots.
    #[inline]
    pub(super) fn try_enter_direct(
        self,
        scratch: &mut Scratch,
        index: BodyIndex,
        body: &PreparedFunc,
        result: ResultSlot,
        limits: RuntimeLimits,
    ) -> Option<CallFrame> {
        let (frame, ends, skipped) = self.direct_frame(scratch, index, body, result, limits)?;
        scratch.enter_refs(skipped.start, skipped.end, body.ref_param_count, ends[0]);
        scratch.set_scalar_end(ends[1]);
        scratch.frames.push(frame);
        Some(frame)
    }

    /// Commit only if the current image and existing storage can admit the call.
    #[inline]
    pub(super) fn try_enter_active(
        self,
        scratch: &mut Scratch,
        heap: &GcHeap,
        target: ScriptCall<'_, '_>,
        result: ResultSlot,
        limits: RuntimeLimits,
    ) -> Option<()> {
        if target.retained.is_some() {
            return None;
        }
        if let ResultSlot::Scalar(dst) = result
            && let Some(bits) = self.try_inline(scratch, heap, target.body, &target.prefix, limits)
        {
            let caller = scratch.frames.last_mut().expect("active dynamic caller");
            scratch.scalars[caller.scalar_base as usize + dst as usize] = bits;
            caller.pc = caller.pc.next();
            return Some(());
        }
        let ([refs, scalars], users) = self.placement(target.body, &target.prefix);
        let frame = CallFrame {
            body: target.index,
            pc: target.body.entry_pc,
            ref_base: u32::try_from(refs).ok()?,
            scalar_base: u32::try_from(scalars).ok()?,
            image: 0,
            destination: CallFrame::to_caller(result),
        };
        let ends = frame.checked_bank_ends(target.body)?;
        if !scratch.admits(ends, limits) {
            return None;
        }
        ReservedCall {
            frame,
            ends,
            ref_outgoing: self.outgoing[0],
            users,
            prefix: target.prefix,
            retained: None,
        }
        .enter(scratch);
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
        let (bases, users) = self.placement(target.body, &target.prefix);
        let retain = target.retained.is_some();
        let frame = CallFrame::new(
            target.index,
            target.body.entry_pc,
            scratch.image_index(retain)?,
            bases,
            destination,
        )?;
        let ends = frame.bank_ends(target.body)?;
        scratch.reserve(ends[0], ends[1], retain, limits)?;
        Ok(ReservedCall {
            frame,
            ends,
            ref_outgoing: self.outgoing[0],
            users,
            prefix: target.prefix,
            retained: target.retained,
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
        let base = self.outgoing[bank];
        let user_args = arguments[bank] - 1;
        let end = base
            .checked_add(arguments[bank])
            .ok_or(Fault::StackOverflow)?;
        let mut required = [scratch.refs.len(), scratch.scalars.len()];
        if end > required[bank] {
            required[bank] = end;
            scratch.reserve_chain(required, scratch.frames.len(), scratch.images.len(), limits)?;
            scratch.refs.resize(required[0], GcSlot::NULL);
            scratch.scalars.resize(required[1], 0);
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
    pub(super) fn restore(&self, scratch: &mut Scratch) {
        let [refs, scalars] = self.caller_ends;
        debug_assert!(refs <= scratch.refs.capacity());
        debug_assert!(scalars <= scratch.scalars.capacity());
        scratch.reset_ref_tail(self.outgoing[0], refs);
        scratch.set_scalar_end(scalars);
    }
}

/// An infallible handoff onto the same scratch, before another stack mutation
/// or safepoint. The caller still owns its original banks until `enter`.
pub(super) struct ReservedCall<'a> {
    frame: CallFrame,
    ends: [usize; 2],
    ref_outgoing: usize,
    users: [usize; 2],
    prefix: CallPrefix<'a>,
    retained: Option<Arc<CodeLease>>,
}

impl ReservedCall<'_> {
    #[inline]
    pub(super) fn enter(self, scratch: &mut Scratch) -> CallFrame {
        let [refs, scalars] = self.ends;
        let ref_base = self.frame.ref_base as usize;
        let scalar_base = self.frame.scalar_base as usize;
        let (prefix_refs, prefix_scalars) = self.prefix.banks();
        scratch.enter_refs(self.ref_outgoing, ref_base, self.users[0], refs);
        scratch.set_scalar_end(scalars);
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
