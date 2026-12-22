use std::{ops::Range, sync::Arc};

use kagari_bytecode::word::{Opcode, ResultSlot, read::PreparedInstruction};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, CodeLease, ExecPc, PreparedFunc, ProgramImage},
    heap::{GcSlot, InterfaceReceiver},
};

use super::{
    CallFrame, Execution, Fault, NATIVE_WINDOW, ReturnTo, Returned, RuntimeLimits, Scratch,
    TAIL_ELIDED_BIT, aggregate::value::Components, frame::clear_arguments,
    jit::check_native_call_stack, roots::RootSite, scratch::Registers,
};

/// A completed synchronous handoff. Matching script frames keep checked
/// components until commit. Host recipients use the canonical value.
pub(super) enum Reply {
    Value(Returned),
    Components(Components),
}

/// Ownership transfer for both overlapping banks. The caller retains its locals;
/// the outgoing area is consumed at admission and restored, cleared of refs,
/// before resuming the caller. The caller PC stays parked until return.
pub(super) struct CallHandoff {
    outgoing: [usize; 2],
    arguments: [usize; 2],
    caller_ends: [usize; 2],
    /// The child cannot overwrite component locals after the wire window.
    mapped: bool,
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

impl<'image> Execution<'image> {
    pub(super) fn call_helper(
        &mut self,
        caller: CallFrame,
        index: BodyIndex,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<(), Fault> {
        let handoff = self.call_handoff(caller, bases);
        let lease = self.frame_lease(caller).child(caller.body, index);
        let body = lease.body(index).expect("verified exact helper target");
        self.admit_script_call(
            handoff,
            ScriptCall {
                index,
                body,
                retained: (!Arc::ptr_eq(&lease, &self.image.code)).then(|| Arc::clone(&lease)),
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
        let body = target.body;
        let reserved =
            handoff.reserve(self.scratch, target, ReturnTo::Caller(result), self.limits)?;
        self.check_reserved_call_stack(&reserved, body, from_native)?;
        Ok(reserved.enter(self.scratch, &self.image.code))
    }

    /// Check without collecting or committing any part of the reserved call.
    pub(super) fn check_reserved_call_stack(
        &self,
        reserved: &ReservedCall<'_>,
        body: &PreparedFunc,
        from_native: bool,
    ) -> Result<(), Fault> {
        let lease = reserved.retained.as_deref().unwrap_or(&self.image.code);
        let frame = reserved.frame;
        let bound = self
            .select_native_entry(lease, frame.body, body)
            // At least one legal implementation must fit. The drive
            // rechecks actual headroom before choosing its implementation.
            .map(|(selected, private)| {
                let entry = selected.code.entry();
                let general = entry.select(false).stack_bytes();
                if private && selected.current && frame.image == 0 {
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
    /// A committed return supplies the resumed frame and, for an active
    /// caller, the body already borrowed for publishing its result.
    #[inline]
    pub(super) fn return_local(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        record: &PreparedInstruction,
    ) -> Option<(CallFrame, Option<&'image PreparedFunc>)> {
        let ReturnTo::Caller(dst) = frame.destination() else {
            return None;
        };
        let stack = &mut self.scratch;
        let caller = stack.frames[stack.frames.len() - 2];
        if caller.native_window() {
            return None;
        }
        // Only the current lease can be borrowed across the next dispatch.
        // A retained caller reacquires its lease in the outer frame loop.
        let active =
            (caller.image == 0).then(|| self.image.code.body(caller.body).expect("linked caller"));
        let target = active.unwrap_or_else(|| {
            caller
                .lease(&self.image.code, &stack.images)
                .body(caller.body)
                .expect("retained caller")
        });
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
                    _ => return None,
                }
            }
            _ => return None,
        }
        let handoff = CallHandoff::new(target, caller, [0, 0]);
        Some((self.retire_child(frame, handoff), active))
    }

    /// Publish a canonical result while the child and its lease are live.
    pub(super) fn return_to_caller(
        &mut self,
        frame: CallFrame,
        returned: Returned,
    ) -> Result<Reply, Fault> {
        let caller = self.scratch.frames[self.scratch.frames.len() - 2];
        let reply = match frame.destination() {
            ReturnTo::Static(slot) => {
                self.finish_static(slot, returned)?;
                Reply::Value(returned)
            }
            ReturnTo::Caller(dst) => self.commit_result(caller, dst, returned)?,
        };
        self.retire_child(frame, self.call_handoff(caller, [0, 0]));
        Ok(reply)
    }

    /// A script child or provider owns the incoming root until the full
    /// result has been checked and committed at the caller's logical slot.
    pub(super) fn commit_result(
        &mut self,
        caller: CallFrame,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<Reply, Fault> {
        let (body, mut registers) = self.scratch.frame_registers(&self.image.code, caller)?;
        let values = if caller.native_window() {
            if let Some(home) = body.native_output(caller.pc) {
                return self.commit_managed(caller, home, result, returned);
            }
            None
        } else {
            body.values.as_deref()
        };
        registers.commit_result(self.heap, values, result, returned)?;
        Ok(Reply::Value(returned))
    }

    #[inline(always)]
    pub(super) fn retire_child(&mut self, frame: CallFrame, handoff: CallHandoff) -> CallFrame {
        if !frame.plain_caller_return() {
            self.release_guards_above(self.scratch.frames.len() - 1);
        }
        self.scratch.frames.pop();
        if frame.image != 0 {
            debug_assert_eq!(frame.image as usize, self.scratch.images.len());
            self.scratch.images.pop();
        }
        handoff.restore_child(self.scratch);
        let caller = self.scratch.frames.last_mut().expect("parked caller");
        // A completed initializer retries its parked static access.
        if let ReturnTo::Caller(_) = frame.destination() {
            caller.publish(caller.pc.next(), RootSite::All);
        }
        *caller
    }
}

impl CallHandoff {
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
        let outgoing = [r + from.local_refs, s + locals];
        Self {
            outgoing,
            arguments: [r + bases[0] as usize, s + bases[1] as usize],
            caller_ends: [r + extent[0], s + extent[1]],
            mapped: !native && from.values.is_some(),
        }
    }

    pub(super) fn entry() -> Self {
        Self {
            outgoing: [0, 0],
            arguments: [0, 0],
            caller_ends: [0, 0],
            mapped: false,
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
    #[inline(always)]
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
        } else if self.mapped {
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
    #[inline(always)]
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
            source: self.mapped.then_some(self.arguments),
        };
        Some(call.enter(scratch, active))
    }

    /// Commit only if the current image and existing storage can admit the call.
    #[inline(always)]
    pub(super) fn try_enter_active(
        self,
        scratch: &mut Scratch,
        target: ScriptCall<'_, '_>,
        result: ResultSlot,
        active: &Arc<CodeLease>,
    ) -> Option<()> {
        if target.retained.is_some() && scratch.images.len() == scratch.images.capacity() {
            return None;
        }
        let (mut bases, users) = self.placement(target.body, &target.prefix);
        if self.mapped {
            bases = self.caller_ends;
        }
        let [refs, scalars] = bases;
        let frame = CallFrame {
            body: target.index,
            pc: target.body.entry_pc,
            ref_base: u32::try_from(refs).ok()?,
            scalar_base: u32::try_from(scalars).ok()?,
            image: scratch.image_index(target.retained.is_some()).ok()?,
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
            retained: target.retained,
            source: self.mapped.then_some(self.arguments),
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
        if self.mapped {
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
            source: self.mapped.then_some(self.arguments),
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
        let base = if self.mapped {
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

    // A native adapter still owns the outgoing window. Script admission
    // already consumed it, so restoring a child never clears it twice.
    pub(super) fn restore(&self, scratch: &mut Scratch, active: &Arc<CodeLease>) {
        self.restore_child(scratch);
        if self.mapped {
            let frame = *scratch.frames.last().expect("active adapter caller");
            let parent = frame.lease(active, &scratch.images);
            let body = parent.body(frame.body).expect("adapter caller");
            clear_arguments(&mut scratch.refs[frame.ref_base as usize..], body);
        }
    }

    #[inline(always)]
    fn restore_child(&self, scratch: &mut Scratch) {
        let [refs, scalars] = self.caller_ends;
        debug_assert!(refs <= scratch.refs.capacity());
        debug_assert!(scalars <= scratch.scalars.capacity());
        if self.mapped {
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
        let prefix = self.prefix.banks().0.len();
        let r = caller.ref_base as usize;
        // A vacant Compact cell can denote an unboxed value. A nonempty
        // cell already owns a managed argument (including a conversion
        // for another lease). Bind each position once, in input order.
        for i in 0..self.users[0] {
            let input = source[0] + i;
            let root = scratch.refs[input];
            if root.is_null()
                && let Some(home) = to.values.as_ref().and_then(|map| map.home(prefix + i))
            {
                let src = storage.stage(input - r).start;
                Registers {
                    refs: &mut scratch.refs,
                    scalars: &mut scratch.scalars,
                }
                .copy_value(
                    caller.absolute(src),
                    self.frame.absolute(home.start),
                    home.layout.width,
                );
            } else {
                scratch.refs[refs + i] = root;
            }
        }
        for i in 0..self.users[1] {
            scratch.scalars[scalars + i] = scratch.scalars[source[1] + i];
        }
        clear_arguments(&mut scratch.refs[r..], from);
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
