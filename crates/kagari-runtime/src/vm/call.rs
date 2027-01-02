use std::sync::Arc;

use kagari_bytecode::word::{Opcode, ResultSlot, read::PreparedInstruction};
use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, ExecPc, PreparedFunc, ProgramImage, Revision, Selection},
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
    /// Each bank may overlap the outgoing window unless the verified
    /// frame extends that bank with component homes or stages.
    mapped: [bool; 2],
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
    pub(super) retained: Option<Selection>,
    pub(super) prefix: CallPrefix<'prefix>,
}

impl<'body> ScriptCall<'body, '_> {
    /// Ordinary calls always select the current body, including in a retained caller.
    #[inline]
    pub(super) fn direct(image: &'body Revision, slot: FunctionRef) -> Option<Self> {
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
        from: &PreparedFunc,
        index: BodyIndex,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<(), Fault> {
        let lease = self.resolved(caller).child(index);
        let body = lease.body.function();
        self.admit_script_call(
            from,
            CallHandoff::new(from, caller, bases),
            ScriptCall {
                index,
                body,
                retained: Some(lease.clone()),
                prefix: CallPrefix::None,
            },
            result,
            false,
        )?;
        Ok(())
    }

    pub(super) fn admit_script_call(
        &mut self,
        from: &PreparedFunc,
        handoff: CallHandoff,
        target: ScriptCall<'_, '_>,
        result: ResultSlot,
        from_native: bool,
    ) -> Result<CallFrame, Fault> {
        let body = target.body;
        let reserved =
            handoff.reserve(self.scratch, target, ReturnTo::Caller(result), self.limits)?;
        self.check_reserved_call_stack(&reserved, body, from_native)?;
        Ok(reserved.enter(self.scratch, Some(from), body))
    }

    /// Check without collecting or committing any part of the reserved call.
    pub(super) fn check_reserved_call_stack(
        &self,
        reserved: &ReservedCall<'_>,
        body: &PreparedFunc,
        from_native: bool,
    ) -> Result<(), Fault> {
        #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
        if self.wasm_enabled() {
            return self.check_wasm_depth();
        }
        let lease = reserved.retained.as_ref();
        let frame = reserved.frame;
        let bound = self
            .select_native_entry(lease, frame.body, body)
            // At least one legal implementation must fit. The drive
            // rechecks actual headroom before choosing its implementation.
            .map(|(selected, private)| {
                let entry = selected.code.entry();
                let general = entry.select(false).stack_bytes();
                if private && selected.current {
                    general.min(entry.select(true).stack_bytes())
                } else if let Some(rebound) = selected.rebound {
                    general.min(rebound.entry().select(true).stack_bytes())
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
        projected_descendant: bool,
    ) -> Option<ExecPc> {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return None;
        }
        if caller.image != 0
            || target != caller.body
            || (!projected_descendant && !caller.plain_caller_return())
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
        let target =
            active.unwrap_or_else(|| caller.resolve(&self.image.code, &stack.images).function());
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
    #[inline(never)]
    pub(super) fn return_to_caller(
        &mut self,
        frame: CallFrame,
        returned: Returned,
    ) -> Result<(Reply, Option<&'image PreparedFunc>), Fault> {
        let caller = self.scratch.frames[self.scratch.frames.len() - 2];
        let active = (caller.image == 0).then(|| self.image.code.resolved(caller.body).function());
        let (reply, handoff) = match frame.destination() {
            ReturnTo::Static(slot) => {
                self.finish_static(slot, returned)?;
                let body = active.unwrap_or_else(|| self.body(caller));
                (
                    Reply::Value(returned),
                    CallHandoff::new(body, caller, [0, 0]),
                )
            }
            ReturnTo::Caller(dst) => self.commit_to(caller, active, dst, returned)?,
        };
        self.retire_child(frame, handoff);
        Ok((reply, active))
    }

    /// A script child or provider owns the incoming root until the full
    /// result has been checked and committed at the caller's logical slot.
    pub(super) fn commit_result(
        &mut self,
        caller: CallFrame,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<Reply, Fault> {
        self.commit_to(caller, None, result, returned)
            .map(|(reply, _)| reply)
    }

    fn commit_to(
        &mut self,
        caller: CallFrame,
        prepared: Option<&PreparedFunc>,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<(Reply, CallHandoff), Fault> {
        let (body, mut registers) = match prepared {
            Some(body) => (body, self.scratch.registers(caller)),
            None => self.scratch.frame_registers(&self.image.code, caller)?,
        };
        let handoff = CallHandoff::new(body, caller, [0, 0]);
        let values = if caller.native_window() {
            if let Some(home) = body.native_output(caller.pc) {
                return Ok((
                    self.commit_managed(caller, home, result, returned)?,
                    handoff,
                ));
            }
            None
        } else {
            body.values.as_deref()
        };
        registers.commit_result(self.heap, values, result, returned)?;
        Ok((Reply::Value(returned), handoff))
    }

    #[inline(always)]
    pub(super) fn release_child(&mut self, frame: CallFrame, handoff: CallHandoff) {
        if !frame.plain_caller_return() {
            self.release_frame_guards();
        }
        self.scratch.frames.pop();
        if frame.image != 0 {
            debug_assert_eq!(frame.image as usize, self.scratch.images.len());
            self.scratch.images.pop();
        }
        handoff.restore_child(self.scratch);
    }

    #[inline(always)]
    pub(super) fn retire_child(&mut self, frame: CallFrame, handoff: CallHandoff) -> CallFrame {
        self.release_child(frame, handoff);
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
            mapped: if native {
                [false; 2]
            } else {
                from.component_banks()
            },
        }
    }

    pub(super) fn entry() -> Self {
        Self {
            outgoing: [0, 0],
            arguments: [0, 0],
            caller_ends: [0, 0],
            mapped: [false; 2],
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

    #[inline]
    fn child_bases(&self, mut bases: [usize; 2]) -> [usize; 2] {
        if self.mapped[0] {
            bases[0] = self.caller_ends[0];
        }
        if self.mapped[1] {
            bases[1] = self.caller_ends[1];
        }
        bases
    }

    /// The VM has staged only the arguments. Initialize the remaining slots.
    #[inline(always)]
    pub(super) fn try_enter_direct(
        &self,
        scratch: &mut Scratch,
        index: BodyIndex,
        body: &PreparedFunc,
        result: ResultSlot,
        from: &PreparedFunc,
    ) -> Option<CallFrame> {
        let (bases, users) = self.placement(body, &CallPrefix::None);
        let bases = self.child_bases(bases);
        let frame =
            CallFrame::new(index, body.entry_pc, 0, bases, ReturnTo::Caller(result)).ok()?;
        let ends = frame.checked_bank_ends(body)?;
        if !scratch.fits_active(ends, 1) {
            return None;
        }
        let call = ReservedCall {
            frame,
            ends,
            ref_outgoing: self.outgoing[0],
            users,
            prefix: CallPrefix::None,
            retained: None,
            source: self.arguments,
            mapped: self.mapped,
        };
        Some(call.enter(scratch, Some(from), body))
    }

    /// Commit only if the current image and existing storage can admit the call.
    #[inline(always)]
    pub(super) fn try_enter_active(
        self,
        scratch: &mut Scratch,
        target: ScriptCall<'_, '_>,
        result: ResultSlot,
        from: &PreparedFunc,
    ) -> Option<CallFrame> {
        if target.retained.is_some() && scratch.images.len() == scratch.images.capacity() {
            return None;
        }
        let (bases, users) = self.placement(target.body, &target.prefix);
        let bases = self.child_bases(bases);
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
            source: self.arguments,
            mapped: self.mapped,
        }
        .enter(scratch, Some(from), target.body);
        Some(frame)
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
        let bases = self.child_bases(bases);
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
            source: self.arguments,
            mapped: self.mapped,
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
        let base = if self.mapped[bank] {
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
    pub(super) fn restore(&self, scratch: &mut Scratch, active: &ProgramImage) {
        self.restore_child(scratch);
        if self.mapped[0] {
            let frame = *scratch.frames.last().expect("active adapter caller");
            let parent = frame.resolve(active, &scratch.images);
            let body = parent.function();
            clear_arguments(&mut scratch.refs[frame.ref_base as usize..], body);
        }
    }

    #[inline(always)]
    fn restore_child(&self, scratch: &mut Scratch) {
        let [refs, scalars] = self.caller_ends;
        debug_assert!(refs <= scratch.refs.capacity());
        debug_assert!(scalars <= scratch.scalars.capacity());
        if self.mapped[0] {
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
    source: [usize; 2],
    mapped: [bool; 2],
    frame: CallFrame,
    ends: [usize; 2],
    ref_outgoing: usize,
    users: [usize; 2],
    prefix: CallPrefix<'a>,
    retained: Option<Selection>,
}

impl ReservedCall<'_> {
    /// Only banks with component tails need relocation. Even when the
    /// reference bank overlaps, a null input may name a scalar-only stage.
    #[inline(never)]
    fn copy_references(&self, scratch: &mut Scratch, from: &PreparedFunc, to: &PreparedFunc) {
        let refs = self.frame.ref_base as usize;
        let caller = *scratch.frames.last().expect("argument owner");
        let storage = from.values.as_deref().expect("component window");
        let prefix = self.prefix.banks().0.len();
        let r = caller.ref_base as usize;
        // A vacant Compact cell can denote an unboxed value. A nonempty
        // cell already owns a managed argument (including a conversion
        // for another lease). Bind each position once, in input order.
        for i in 0..self.users[0] {
            let input = self.source[0] + i;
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
        if self.mapped[0] {
            clear_arguments(&mut scratch.refs[r..], from);
        }
    }

    #[inline(always)]
    pub(super) fn enter(
        self,
        scratch: &mut Scratch,
        from: Option<&PreparedFunc>,
        to: &PreparedFunc,
    ) -> CallFrame {
        let [refs, scalars] = self.ends;
        let ref_base = self.frame.ref_base as usize;
        let scalar_base = self.frame.scalar_base as usize;
        let (prefix_refs, prefix_scalars) = self.prefix.banks();
        scratch.scalars.expose(scalars);
        if self.mapped[1] {
            let source = self.source[1];
            match self.users[1] {
                0 => {}
                1 => scratch.scalars[scalar_base] = scratch.scalars[source],
                count => scratch
                    .scalars
                    .copy_within(source..source + count, scalar_base),
            }
        }
        if self.mapped[0] {
            scratch.reset_ref_tail(ref_base, refs);
        } else {
            scratch.enter_refs(self.ref_outgoing, ref_base, self.users[0], refs);
        }
        if self.mapped[0] || (self.mapped[1] && self.users[0] != 0 && to.values.is_some()) {
            self.copy_references(scratch, from.expect("mapped caller"), to);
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
