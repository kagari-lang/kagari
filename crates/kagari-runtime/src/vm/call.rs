use std::sync::Arc;

use kagari_bytecode::word::ResultSlot;
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, CodeLease, PreparedFunc},
    heap::{GcSlot, InterfaceReceiver},
};

use super::{CallFrame, Execution, Fault, Limits, ReturnTo, Returned, Scratch, TAIL_ELIDED_BIT};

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
        handoff
            .reserve(
                self.scratch,
                ScriptCall {
                    index,
                    body,
                    retained: (caller.image != 0).then(|| Arc::clone(&lease)),
                    prefix: CallPrefix::None,
                },
                ReturnTo::Caller(result),
                self.limits,
            )?
            .enter(self.scratch);
        Ok(())
    }

    /// Enter the current body of `slot` for an ordinary call from `caller`,
    /// whose running body is `caller_body`. Returns the frame then on top: the
    /// callee's, or `caller` after a certified self-tail replacement.
    #[inline]
    pub(super) fn call(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        slot: FunctionRef,
        bases: [u32; 2],
        result: ResultSlot,
        observed: bool,
    ) -> Result<CallFrame, Fault> {
        // Ordinary calls select current code even in a retained frame.
        let index = self
            .image
            .body_index(slot)
            .expect("linked current dispatch");
        let body = self.image.code.body(index).expect("linked direct target");
        if !observed && self.can_reuse_tail(caller, index, body) {
            let start = caller.scalar_base as usize + bases[1] as usize;
            let count = body.scalar_param_count;
            if count != 0 {
                // The outgoing snapshot already has parallel-assignment order.
                self.scratch
                    .scalars
                    .copy_within(start..start + count, caller.scalar_base as usize);
            }
            let frame = self.scratch.frames.last_mut().expect("active tail frame");
            frame.pc = body.entry_pc;
            frame.destination |= TAIL_ELIDED_BIT;
            return Ok(*frame);
        }
        Ok(CallHandoff::new(caller_body, caller, bases)
            .reserve(
                self.scratch,
                ScriptCall {
                    index,
                    body,
                    retained: None,
                    prefix: CallPrefix::None,
                },
                ReturnTo::Caller(result),
                self.limits,
            )?
            .enter(self.scratch))
    }

    fn can_reuse_tail(&self, caller: CallFrame, target: BodyIndex, body: &PreparedFunc) -> bool {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return false;
        }
        // A retained frame cannot reuse itself for a current-epoch body, even
        // when both epochs happened to assign that body the same dense index.
        caller.image == 0
            && caller.body == target
            && body.is_self_tail_call(caller.pc)
            && body.total_refs == 0
            && body.max_out_refs == 0
            && matches!(caller.destination(), ReturnTo::Caller(_))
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
        if let ReturnTo::Static(slot) = destination {
            self.finish_static(slot, returned)?;
        }
        self.scratch.frames.pop();
        if frame.image != 0 {
            debug_assert_eq!(frame.image as usize, self.scratch.images.len());
            self.scratch.images.pop();
        }
        let caller = *self
            .scratch
            .frames
            .last()
            .expect("surviving compact caller");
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
            (Returned::Ref(value), ResultSlot::Ref(slot)) => {
                self.scratch.refs[caller.ref_base as usize + slot as usize] = value
            }
            _ => unreachable!("verified return bank"),
        }
        let pc = caller.word_pc();
        self.advance(self.body(caller).instruction(pc).next_pc(pc));
        Ok(*self
            .scratch
            .frames
            .last()
            .expect("surviving compact caller"))
    }
}

impl CallHandoff {
    /// The transfer out of `caller`, whose running body is `from`.
    #[inline]
    fn new(from: &PreparedFunc, caller: CallFrame, bases: [u32; 2]) -> Self {
        let r = caller.ref_base as usize;
        let s = caller.scalar_base as usize;
        let outgoing = [r + from.total_refs, s + from.total_scalars];
        Self {
            outgoing,
            arguments: [r + bases[0] as usize, s + bases[1] as usize],
            caller_ends: [
                outgoing[0] + from.max_out_refs,
                outgoing[1] + from.max_out_scalars,
            ],
        }
    }

    pub(super) fn entry() -> Self {
        Self {
            outgoing: [0, 0],
            arguments: [0, 0],
            caller_ends: [0, 0],
        }
    }

    /// Reserve both banks, the frame, and any exact lease without consuming
    /// staged arguments. Only spare capacity can change on failure.
    #[inline]
    pub(super) fn reserve<'a>(
        self,
        scratch: &mut Scratch,
        target: ScriptCall<'_, 'a>,
        destination: ReturnTo,
        limits: Limits,
    ) -> Result<ReservedCall<'a>, Fault> {
        let mut users = [target.body.ref_param_count, target.body.scalar_param_count];
        match target.prefix {
            CallPrefix::Interface(InterfaceReceiver::Ref(_)) => users[0] -= 1,
            CallPrefix::Interface(InterfaceReceiver::Scalar(_)) => users[1] -= 1,
            CallPrefix::Future(_) => users = [0, 0],
            CallPrefix::None | CallPrefix::Closure(_) => {}
        }
        let base = |bank: usize| {
            if users[bank] == 0 {
                self.outgoing[bank]
            } else {
                self.arguments[bank]
            }
        };
        let retain = target.retained.is_some();
        let frame = CallFrame::new(
            target.index,
            target.body.entry_pc,
            scratch.image_index(retain)?,
            [base(0), base(1)],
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
        limits: Limits,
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

    pub(super) fn restore(&self, scratch: &mut Scratch) {
        let [refs, scalars] = self.caller_ends;
        debug_assert!(refs <= scratch.refs.capacity());
        debug_assert!(scalars <= scratch.scalars.capacity());
        scratch.set_ref_end(refs);
        scratch.refs[self.outgoing[0]..].fill(GcSlot::NULL);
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
        let (prefix_refs, prefix_scalars): (&[_], &[_]) = match &self.prefix {
            CallPrefix::None => (&[], &[]),
            CallPrefix::Closure(captures) | CallPrefix::Future(captures) => {
                (captures.refs, captures.scalars)
            }
            CallPrefix::Interface(receiver) => receiver.banks(),
        };
        scratch.set_ref_end(refs);
        scratch.set_scalar_end(scalars);
        bind_prefix(&mut scratch.refs, ref_base, self.users[0], prefix_refs);
        bind_prefix(
            &mut scratch.scalars,
            scalar_base,
            self.users[1],
            prefix_scalars,
        );
        scratch.refs[self.ref_outgoing..ref_base].fill(GcSlot::NULL);
        scratch.refs[ref_base + prefix_refs.len() + self.users[0]..].fill(GcSlot::NULL);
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
