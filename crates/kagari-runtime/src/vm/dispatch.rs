//! Dispatch within a verified Compact body and publish its cursor on transfers.

#[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
mod arm64;
mod effects;

use std::sync::Arc;

use kagari_bytecode::word::{
    Opcode::{
        self, AddI32, AddI32Imm, AddI64, CallDirect, EqI32, Jump, JumpBack, JumpBackLong,
        JumpIfFalse, JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst,
        LoadConstWide, LoadImmI, LtI32, LtI64, MoveRef, MoveScalar, MoveToOutRef, MoveToOutScalar,
        MulI32, MulI32Imm, ReturnRef, ReturnScalar, ReturnUnit, SubI32, SubI32Imm, SubI64, Trap,
    },
    ResultSlot,
    read::Dispatch::{self, Word},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap::ArrayKind,
    ids::FunctionRef,
    numeric_exec::payload::operation::{FloatType, ScalarOperation},
    operations::LoopPredicate,
};
use kagari_types::{
    arithmetic::{ArithmeticError, IntegerBinaryOp, i32_binary, i64_binary},
    scalar::{BuiltinType, error::ScalarError},
};

use super::{
    Execution, Fault, FaultOrigin, ReturnTo, Returned, RunOutcome,
    call::{CallHandoff, CallPrefix, ScriptCall},
    debug::DebugDispatch,
    futures::PendingAwait,
    group::GroupValue,
    interfaces::{InterfaceDispatch, InterfaceMode},
    roots::RootSite,
};
use crate::{code::ExecPc, heap::GcSlot};

pub(super) enum FrameEffect {
    Continue,
    EnteredFrame,
    Waiting(PendingAwait),
}

impl Execution<'_> {
    pub(super) fn drive_task(
        &mut self,
        fault_origin: &mut FaultOrigin,
        debug: Option<DebugDispatch<'_, '_>>,
        fresh_frame: bool,
    ) -> Result<RunOutcome, Fault> {
        match self.drive_until_boundary(0, fault_origin, debug, fresh_frame)? {
            RunOutcome::Complete(returned) => self.finish(returned).map(RunOutcome::Complete),
            RunOutcome::Waiting(pending) => Ok(RunOutcome::Waiting(pending)),
        }
    }

    #[inline]
    pub(super) fn run_sync(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
    ) -> Result<Returned, Fault> {
        match self.drive_until_boundary(floor, fault_origin, None, true) {
            Ok(RunOutcome::Complete(returned)) => Ok(returned),
            Ok(RunOutcome::Waiting(_)) => Err(Fault::SuspensionUnavailable),
            Err(fault) => Err(fault),
        }
    }

    /// Drives frames above `floor`, leaving the completing frame and its banks
    /// live for the caller's return handoff.
    #[inline(always)]
    fn drive_until_boundary(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        debug: Option<DebugDispatch<'_, '_>>,
        fresh_frame: bool,
    ) -> Result<RunOutcome<Returned>, Fault> {
        let native_enabled = debug.is_none() && self.native_enabled(fresh_frame);
        if fresh_frame && let Some(returned) = self.enter_frame(native_enabled, fault_origin)? {
            return Ok(RunOutcome::Complete(returned));
        }
        self.interpret(floor, fault_origin, debug, native_enabled)
    }

    // A newly admitted frame either completes here or starts interpretation.
    // A resumed caller or parked task must never replay this selection.
    #[inline]
    fn enter_frame(
        &mut self,
        native_enabled: bool,
        fault_origin: &mut FaultOrigin,
    ) -> Result<Option<Returned>, Fault> {
        if native_enabled && let Some(returned) = self.try_run_native(fault_origin)? {
            return Ok(Some(returned));
        }
        self.observe_interpreted();
        Ok(None)
    }

    fn interpret(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        mut debug: Option<DebugDispatch<'_, '_>>,
        native_enabled: bool,
    ) -> Result<RunOutcome<Returned>, Fault> {
        let observing = self.observation.is_some();
        let (call, effect) = if debug.is_some() {
            (RootSite::All, RootSite::All)
        } else {
            (RootSite::Suspended, RootSite::Inputs)
        };
        let batch = {
            let eligible = debug.is_none();
            #[cfg(test)]
            let eligible = eligible && self.before_instruction.is_none();
            eligible
        };
        let needs_host_checks = !self.no_host_handles();
        let substitute = batch && !observing && self.scratch.reentry_failure.is_none();
        'frame: loop {
            // Only the bank bases of this snapshot survive a step. Read the
            // live frame for the current PC and return or guard metadata.
            let mut frame = *self.scratch.frames.last().expect("active compact frame");
            let image = self.image;
            let retained;
            let lease = if frame.image == 0 {
                &image.code
            } else {
                retained = Arc::clone(self.frame_lease(frame));
                &retained
            };
            let mut body = lease.body(frame.body).expect("linked body slot");
            let mut suffix = body.suffix(frame.pc);
            let mut registers = self.scratch.registers(frame);

            // Continue in an active frame after a transfer. Reborrow both
            // banks even if the same body resumes. Either Vec may have moved.
            macro_rules! resume {
                ($next:expr, $at:expr) => {
                    resume!(
                        $next,
                        $at,
                        image.code.body($next.body).expect("linked body slot")
                    )
                };
                ($next:expr, $at:expr, $body:expr) => {{
                    body = $body;
                    frame = $next;
                    registers = self.scratch.registers(frame);
                    suffix = body.suffix($at);
                    continue;
                }};
            }

            macro_rules! current {
                () => {
                    *self.scratch.frames.last().expect("active compact frame")
                };
            }
            'dispatch: loop {
                // Only non-collecting operations share the register loan.
                // Publish its ordinal for observation, transfer, parking or
                // faults. A taken branch selects a new suffix in this body.
                // An observer may reenter, so the record is fetched after it
                // and no operand is live across its call.
                #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
                if batch {
                    // SAFETY: selection and resume bind both loans to this
                    // verified frame. Stepping is inactive. Retaining stores
                    // stop before mutation when Host checks may be needed.
                    // The segment returns before any enabled poll or effect.
                    suffix = unsafe {
                        arm64::advance(body, suffix, &mut registers, self.heap, needs_host_checks)
                    };
                }
                let pc = body.position(suffix);
                if let Some(debug) = &mut debug {
                    self.publish_pc(pc);
                    debug.observe(self, body.record(pc).original_opcode());
                    registers = self.scratch.registers(frame);
                }
                #[cfg(test)]
                if self.before_instruction.is_some() {
                    self.publish_pc(pc);
                    if let Some(observe) = &mut self.before_instruction {
                        let frame = current!();
                        observe(self.heap, self.scratch, frame, body.record(pc).opcode());
                    }
                    registers = self.scratch.registers(frame);
                }
                let (instruction, remaining) = suffix.split_first().expect("verified cursor");
                // The scalar bank as the straight-line arms reach it.
                macro_rules! scalars {
                    ($slot:expr) => {
                        registers.scalars[$slot as usize]
                    };
                }
                macro_rules! copy_field {
                    ($read:ident) => {{
                        scalars!($read.b()) = scalars!($read.c());
                        #[cfg(test)]
                        {
                            self.scratch.field_copies += 1;
                            registers = self.scratch.registers(frame);
                        }
                    }};
                }
                // Register, immediate and fused forms commit to A only on success.
                macro_rules! integer {
                    ($binary:ident, $op:ident, $lhs:expr, $rhs:expr) => {
                        match $binary(IntegerBinaryOp::$op, $lhs, $rhs, body.overflow) {
                            Ok(value) => scalars!(instruction.a()) = value as u64,
                            Err(error) => return Err(self.numeric_fault(error.into(), pc)),
                        }
                    };
                    ($binary:ident, $op:ident, $width:ty) => {
                        integer!(
                            $binary,
                            $op,
                            scalars!(instruction.b()) as $width,
                            scalars!(instruction.c()) as $width
                        )
                    };
                    ($op:ident, $rhs:expr) => {
                        integer!(i32_binary, $op, scalars!(instruction.b()) as i32, $rhs)
                    };
                }
                // A poll at a transfer or a back edge. `Fault` owns `Box<Fault>`
                // causes, so its drop glue is recursive and never inlined: the
                // ordinary path leaves no `Result` temporary to drop.
                macro_rules! poll {
                    ($on_fault:expr) => {
                        if EXECUTION_CANCELLATION && self.cancel.check().is_err() {
                            $on_fault;
                            return Err(Fault::Cancelled);
                        }
                    };
                }
                macro_rules! float64 {
                    ($operation:ident) => {
                        scalars!(instruction.a()) = ScalarOperation::$operation(FloatType::F64)
                            .evaluate(
                                scalars!(instruction.b()),
                                scalars!(instruction.c()),
                                body.overflow,
                            )
                            .expect("infallible f64 arithmetic")
                    };
                }
                match instruction.dispatch {
                    Dispatch::AddF64 => float64!(FloatAdd),
                    Dispatch::MulF64 => float64!(FloatMul),
                    Dispatch::SubF64 => float64!(FloatSub),
                    Dispatch::DivF64 => float64!(FloatDiv),
                    Word(LoadImmI) => {
                        scalars!(instruction.a()) = instruction.imm() as i64 as u64;
                    }
                    Word(LoadConst | LoadConstWide) => {
                        scalars!(instruction.a()) = body
                            .constant_bits(instruction.index())
                            .expect("verified scalar constant");
                    }
                    Word(Opcode::LoadString | Opcode::LoadStringWide) => {
                        registers.refs[instruction.a() as usize] =
                            body.literal_slot(instruction.index());
                    }
                    Word(MoveScalar | MoveToOutScalar) => {
                        scalars!(instruction.a()) = scalars!(instruction.b());
                    }
                    Dispatch::GroupField => {
                        if let Err(fault) = registers.wide_field(self.heap, instruction) {
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                    }
                    Dispatch::GroupArrayGet | Dispatch::GroupArraySet => {
                        if let Err(fault) = registers.wide_access(self.heap, instruction) {
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                    }
                    Dispatch::GroupMake => registers.make_group(instruction),
                    Dispatch::MixedMake => registers.make_mixed(instruction),
                    Dispatch::MixedTuple | Dispatch::MixedCopy => registers.copy_mixed(instruction),
                    Dispatch::GroupCopy => {
                        let src = instruction.b() as usize;
                        registers.scalars.copy_within(
                            src..src + instruction.c() as usize,
                            instruction.a() as usize,
                        );
                    }
                    Dispatch::GroupTag => {
                        let tag = scalars!(instruction.a());
                        scalars!(instruction.b()) = if instruction.index() != 0 {
                            u64::from(tag == u64::from(instruction.c()))
                        } else {
                            tag
                        };
                    }
                    Dispatch::GroupPayload | Dispatch::GroupRoot => {
                        if let Err(fault) = registers.group_payload(instruction) {
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                    }
                    Dispatch::RangeBounds => {
                        scalars!(instruction.a()) = scalars!(instruction.b());
                        scalars!(instruction.c()) = scalars!(instruction.index());
                    }
                    Dispatch::RangeOpenSigned | Dispatch::RangeOpenUnsigned => {
                        let cursor = instruction.a();
                        let first = scalars!(instruction.b());
                        let limit = scalars!(instruction.c());
                        let inclusive = instruction.index() != 0;
                        // Canonical integers already have their sign or zero
                        // extension. Only a nonempty exclusive range needs
                        // a predecessor, which then exists in that width.
                        let before = if instruction.dispatch == Dispatch::RangeOpenSigned {
                            (first as i64) < (limit as i64)
                        } else {
                            first < limit
                        };
                        scalars!(cursor) = first;
                        scalars!(cursor + 3) = 0;
                        scalars!(cursor + 1) = limit.wrapping_sub(u64::from(before && !inclusive));
                        scalars!(cursor + 2) = u64::from(before || (inclusive && first == limit));
                    }
                    Dispatch::RangeYield => {
                        let cursor = instruction.b();
                        // Step only after a previous item below the last
                        // one. Carrier wrap from signed -1 to 0 is exact.
                        let current = scalars!(cursor).wrapping_add(scalars!(cursor + 3));
                        scalars!(cursor) = current;
                        scalars!(instruction.a()) = current;
                        scalars!(cursor + 2) = u64::from(current != scalars!(cursor + 1));
                        scalars!(cursor + 3) = 1;
                    }
                    Word(MoveRef | MoveToOutRef) => {
                        registers.refs[instruction.a() as usize] =
                            registers.refs[instruction.b() as usize];
                    }
                    Word(AddI32) => integer!(i32_binary, Add, i32),
                    Word(AddI32Imm) => integer!(Add, instruction.signed_c()),
                    Word(SubI32) => integer!(i32_binary, Sub, i32),
                    Word(SubI32Imm) => integer!(Sub, instruction.signed_c()),
                    Word(MulI32) => integer!(i32_binary, Mul, i32),
                    Word(MulI32Imm) => integer!(Mul, instruction.signed_c()),
                    Word(AddI64) => integer!(i64_binary, Add, i64),
                    Word(SubI64) => integer!(i64_binary, Sub, i64),
                    Word(EqI32) => {
                        scalars!(instruction.a()) = u64::from(
                            (scalars!(instruction.b()) as i32)
                                == (scalars!(instruction.c()) as i32),
                        );
                    }
                    Word(LtI32) => {
                        scalars!(instruction.a()) = u64::from(
                            (scalars!(instruction.b()) as i32) < (scalars!(instruction.c()) as i32),
                        );
                    }
                    Word(LtI64) => {
                        scalars!(instruction.a()) = u64::from(
                            (scalars!(instruction.b()) as i64) < (scalars!(instruction.c()) as i64),
                        );
                    }
                    Word(Opcode::RemI32Imm) => integer!(Rem, instruction.imm()),
                    Word(
                        op @ (Opcode::NumericUnary
                        | Opcode::NumericConvert
                        | Opcode::NumericBinary
                        | Opcode::NumericBinaryImm),
                    ) => {
                        let lhs = scalars!(instruction.b());
                        // Only register binaries read C as a slot. Unary and
                        // conversion forms require a zero byte in that lane.
                        let rhs = if op == Opcode::NumericBinary {
                            scalars!(instruction.c())
                        } else {
                            instruction.signed_c() as u64
                        };
                        match body.evaluate_numeric(instruction.extension().bits(), lhs, rhs) {
                            Ok(value) => scalars!(instruction.a()) = value,
                            Err(error) => return Err(self.numeric_fault(error, pc)),
                        }
                    }
                    Word(Jump | JumpLong) => {
                        suffix = body.suffix(ExecPc::branch(instruction));
                        continue;
                    }
                    Word(JumpBack | JumpBackLong) => {
                        poll!({
                            self.publish_pc(pc);
                        });
                        suffix = body.suffix(ExecPc::branch(instruction));
                        continue;
                    }
                    Word(op @ (JumpIfTrue | JumpIfTrueLong | JumpIfFalse | JumpIfFalseLong)) => {
                        let when = matches!(op, JumpIfTrue | JumpIfTrueLong);
                        if (scalars!(instruction.a()) != 0) == when {
                            suffix = body.suffix(ExecPc::branch(instruction));
                            continue;
                        }
                    }
                    Word(Opcode::JumpIfEqI32) => {
                        let equal = scalars!(instruction.a()) == scalars!(instruction.b());
                        if equal != (instruction.flags_c() != 0) {
                            suffix = body.suffix(ExecPc::branch(instruction));
                            continue;
                        }
                    }
                    Word(op @ (Opcode::JumpIfLtI32 | Opcode::JumpIfLtI32Imm)) => {
                        let rhs = if op == Opcode::JumpIfLtI32 {
                            scalars!(instruction.b()) as i32
                        } else {
                            instruction.signed_b()
                        };
                        let invert = instruction.flags_c() != 0;
                        if ((scalars!(instruction.a()) as i32) < rhs) != invert {
                            suffix = body.suffix(ExecPc::branch(instruction));
                            continue;
                        }
                    }
                    Word(
                        op @ (Opcode::ForLoopI32
                        | Opcode::ForLoopI64
                        | Opcode::ForLoopNeI32
                        | Opcode::ForLoopNeI64),
                    ) => {
                        let (width, predicate) = op.loop_control().expect("counted loop");
                        // A wrapping step can change the edge. Read the limit
                        // after committing the update, even for aliased lanes.
                        let index = scalars!(instruction.a());
                        let step = instruction.signed_c();
                        if width == BuiltinType::I32 {
                            integer!(i32_binary, Add, index as i32, step);
                        } else {
                            integer!(i64_binary, Add, index as i64, i64::from(step));
                        }
                        let next = scalars!(instruction.a());
                        let limit = scalars!(instruction.b());
                        let again = match predicate {
                            LoopPredicate::Less => (next as i64) < (limit as i64),
                            LoopPredicate::NotEqual => next != limit,
                        };
                        if again {
                            poll!({
                                self.publish_pc(pc);
                                *fault_origin = FaultOrigin::ForLoopBackEdge;
                            });
                            suffix = body.suffix(ExecPc::branch(instruction));
                            continue;
                        }
                    }
                    Word(Opcode::Switch) => {
                        suffix =
                            body.suffix(body.switch_target(instruction, scalars!(instruction.a())));
                        continue;
                    }
                    Dispatch::InlineCall
                    | Dispatch::InlineCallAndCopy
                    | Dispatch::ManagedDirect
                    | Dispatch::SplitDirect
                    | Word(CallDirect) => {
                        let caller = self.publish_site(pc, call);
                        poll!({});
                        let slot =
                            FunctionRef::new(instruction.extension().function_target() as usize);
                        let managed = instruction.dispatch == Dispatch::ManagedDirect;
                        let target =
                            ScriptCall::direct(image, slot, managed).expect("linked direct target");
                        let bases = [instruction.a(), instruction.b()];
                        if instruction.is_self_tail()
                            && debug.is_none()
                            && let Some(entry) =
                                self.restart_self_tail(caller, body, target.index, bases[1])
                        {
                            registers = self.scratch.registers(frame);
                            suffix = body.suffix(entry);
                            continue;
                        }
                        let result = instruction.direct_result().expect("verified direct result");
                        let handoff = CallHandoff::new(body, caller, bases);
                        let callee = target.body;
                        let exact =
                            caller.image == 0 && instruction.dispatch != Dispatch::SplitDirect;
                        if exact
                            && !(native_enabled
                                && self
                                    .select_native_entry(&image.code, target.index)
                                    .is_some())
                        {
                            if instruction.dispatch != Word(CallDirect) && substitute {
                                match result {
                                    ResultSlot::Scalar(dst) => {
                                        if let Some(bits) = handoff.try_inline(
                                            self.scratch,
                                            self.heap,
                                            callee,
                                            &CallPrefix::None,
                                        ) {
                                            registers = self.scratch.registers(frame);
                                            registers.scalars[dst as usize] = bits;
                                            suffix = if instruction.dispatch
                                                == Dispatch::InlineCallAndCopy
                                            {
                                                let (read, rest) = remaining
                                                    .split_first()
                                                    .expect("proved field read");
                                                copy_field!(read);
                                                rest
                                            } else {
                                                remaining
                                            };
                                            continue 'dispatch;
                                        }
                                    }
                                    ResultSlot::Unit
                                        if handoff
                                            .try_unit(self.scratch, self.heap, callee)
                                            .is_some() =>
                                    {
                                        registers = self.scratch.registers(frame);
                                        suffix = remaining;
                                        continue 'dispatch;
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(entered) =
                                handoff.try_enter_direct(self.scratch, target.index, callee, result)
                            {
                                if observing {
                                    self.observe_interpreted();
                                }
                                resume!(entered, entered.pc, callee);
                            }
                        }
                        let entered = if exact {
                            self.admit_script_call(handoff, target, result, false)?
                        } else {
                            // resume! can enter a current body from a retained
                            // frame without restarting the outer lease loop.
                            let original = if caller.image == 0 {
                                callee
                            } else {
                                lease
                                    .direct_target(slot, managed)
                                    .ok_or(Fault::InvalidEntry)?
                                    .1
                            };
                            self.admit_adapted_direct(
                                handoff,
                                original,
                                target,
                                instruction,
                                false,
                            )?
                        };
                        if !native_enabled && !observing {
                            resume!(entered, entered.pc, callee);
                        }
                        break 'dispatch;
                    }
                    Word(Opcode::CallInterface) => {
                        let caller = self.publish_site(pc, call);
                        let mode = if substitute && caller.image == 0 {
                            InterfaceMode::Batch { native_enabled }
                        } else {
                            InterfaceMode::Interpreter
                        };
                        match self.call_interface(caller, instruction, mode)? {
                            InterfaceDispatch::CompletedNative(_) => {
                                registers = self.scratch.registers(frame);
                            }
                            InterfaceDispatch::InBatch => {
                                let entered = current!();
                                resume!(entered, entered.pc);
                            }
                            InterfaceDispatch::Script => {
                                break 'dispatch;
                            }
                        }
                    }
                    Word(Opcode::CallClosure) => {
                        poll!({
                            self.publish_pc(pc);
                        });
                        self.publish_site(pc, call);
                        if substitute
                            && self.try_call_active_closure(body, instruction, native_enabled)
                        {
                            let entered = current!();
                            resume!(entered, entered.pc);
                        }
                        if let Err(fault) = self.call_closure(body, instruction, false) {
                            // Admission left the receiver and arguments in the
                            // caller. Its suspended root mask cannot apply.
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                        break 'dispatch;
                    }
                    Dispatch::ReturnEmpty
                    | Dispatch::ReturnGroup
                    | Word(ReturnUnit | ReturnScalar | ReturnRef) => {
                        let returned = match instruction.dispatch {
                            Word(ReturnUnit) => Returned::Unit,
                            Word(ReturnScalar) => Returned::Scalar(scalars!(instruction.a())),
                            Word(ReturnRef) => {
                                Returned::Ref(registers.refs[instruction.a() as usize])
                            }
                            Dispatch::ReturnEmpty => Returned::Ref(
                                GcSlot::inline_enum(instruction.b() as u16, None)
                                    .expect("verified empty alternative"),
                            ),
                            Dispatch::ReturnGroup => {
                                let first = instruction.a() as usize;
                                if let Some(shape) = body.group_result()
                                    && let Some(words) =
                                        GroupValue::read(shape, &registers.scalars[first..], || {
                                            registers.refs[instruction.b() as usize]
                                        })
                                {
                                    Returned::Group(words)
                                } else {
                                    self.publish_pc(pc);
                                    return Err(Fault::InvalidEntry);
                                }
                            }
                            _ => unreachable!("verified return"),
                        };

                        if self.scratch.frames.len() == floor + 1 {
                            self.publish_pc(pc);
                            return Ok(RunOutcome::Complete(returned));
                        }
                        // The common return stays inside the active image and
                        // addresses caller locals. Commit the result, pop,
                        // restore the caller's bank lengths and resume. A
                        // retained lease, static destination or outstanding
                        // guard keeps the general path.
                        let resumed = 'returned: {
                            let returning = current!();
                            let destination = returning.destination();
                            if returning.image != 0 || !returning.plain_caller_return() {
                                break 'returned None;
                            }
                            let frames = &self.scratch.frames;
                            let Some(caller) = frames.get(frames.len() - 2).copied() else {
                                break 'returned None;
                            };
                            if caller.image != 0 {
                                break 'returned None;
                            }
                            let Some(caller_body) = image.code.body(caller.body) else {
                                break 'returned None;
                            };
                            let ReturnTo::Caller(result) = destination else {
                                unreachable!("caller destination")
                            };
                            // Boxing can collect. Publish the returning PC and
                            // finish through the rooted handoff in that case.
                            if !self.scratch.registers(caller).try_commit_return(
                                caller_body,
                                caller.pc,
                                result,
                                returned,
                            ) {
                                break 'returned None;
                            }
                            let scratch = &mut self.scratch;
                            scratch.frames.pop();
                            CallHandoff::new(caller_body, caller, [0, 0]).restore(scratch);
                            // The returning frame is gone and no observer or
                            // faultable work intervenes. As on fallthrough, the
                            // suffix owns the PC until the next publication.
                            let next = caller.pc.next();
                            break 'returned Some((caller, next, caller_body));
                        };
                        match resumed {
                            Some((caller, next, caller_body)) => resume!(caller, next, caller_body),
                            None => {
                                // Only a frame of the active image can be resumed
                                // without reloading a retained lease.
                                let returning = self.publish_pc(pc);
                                self.return_to_caller(returning, returned)?;
                                let resumed = current!();
                                if resumed.image != 0 {
                                    continue 'frame;
                                }
                                resume!(resumed, resumed.pc)
                            }
                        }
                    }

                    // The current image selects the adapter.
                    Dispatch::GroupBuffer => {
                        let linked = image.native_call(instruction.extension().function_target());
                        if let Err(fault) = registers.group_buffer(
                            self.heap,
                            linked,
                            instruction,
                            body.local_refs,
                            self.cancel,
                        ) {
                            self.publish_site(pc, call);
                            return Err(fault);
                        }
                    }
                    Word(Opcode::CallNative) => {
                        let linked = image.native_call(instruction.extension().function_target());
                        match registers.try_native(
                            self.heap,
                            linked,
                            instruction,
                            body.local_refs,
                            self.cancel,
                        ) {
                            Ok(true) => {}
                            Ok(false) => {
                                let caller = self.publish_site(pc, call);
                                self.call_native(caller, body, instruction, linked)?;
                                registers = self.scratch.registers(frame);
                            }
                            Err(fault) => {
                                self.publish_site(pc, call);
                                return Err(fault);
                            }
                        }
                    }
                    Word(Trap) => {
                        self.publish_pc(pc);
                        return Err(Fault::Trap);
                    }
                    // The verified block reaches this read only through a
                    // successful nonwriting call. It cannot park or reenter.
                    // A retained caller can select a different implementation.
                    Dispatch::ReuseScalarField if substitute && frame.image == 0 => {
                        copy_field!(instruction);
                    }
                    Word(Opcode::GetEnumPayloadRef) if instruction.flags_c() != 0 => {
                        if let Err(fault) = registers.project_enum_ref(body, instruction, self.heap)
                        {
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                    }
                    Dispatch::ReuseScalarField
                    | Word(
                        Opcode::GetStructFieldScalar
                        | Opcode::GetStructFieldRef
                        | Opcode::GetEnumPayloadScalar
                        | Opcode::GetEnumPayloadRef
                        | Opcode::SetStructFieldScalar,
                    ) if registers.try_field(instruction, self.heap) => {}
                    Word(
                        op @ (Opcode::ArrayGetScalar
                        | Opcode::ArrayGetRef
                        | Opcode::ArraySetScalar
                        | Opcode::ArraySetRef),
                    ) if (op != Opcode::ArraySetRef || !needs_host_checks)
                        && (!matches!(op, Opcode::ArrayGetRef | Opcode::ArraySetRef)
                            || body.array_transfer(instruction).physical() != ArrayKind::Wide) =>
                    {
                        if let Err(fault) = registers.array_access(self.heap, body, instruction) {
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                    }
                    Word(Opcode::EnumTag | Opcode::TestEnumVariant)
                        if registers.try_enum_tag(instruction, self.heap) => {}
                    Dispatch::EnumPortable
                    | Dispatch::EnumTagOnly
                    | Dispatch::EnumScalar
                    | Dispatch::EnumRef
                        if registers.try_make_enum(body, instruction, needs_host_checks) => {}
                    Word(_)
                    | Dispatch::GroupArray
                    | Dispatch::GroupCell
                    | Dispatch::WideField
                    | Dispatch::ReuseScalarField
                    | Dispatch::EnumPortable
                    | Dispatch::EnumTagOnly
                    | Dispatch::EnumScalar
                    | Dispatch::EnumRef => {
                        let current = self.publish_site(pc, effect);
                        match self.execute_effect(current, body, instruction)? {
                            FrameEffect::Continue => {
                                registers = self.scratch.registers(frame);
                            }
                            FrameEffect::EnteredFrame => {
                                break 'dispatch;
                            }
                            FrameEffect::Waiting(pending) => {
                                return Ok(RunOutcome::Waiting(pending));
                            }
                        }
                    }
                }
                suffix = remaining;
            }
            if let Some(returned) = self.enter_frame(native_enabled, fault_origin)? {
                let frame = *self.scratch.frames.last().expect("returning native callee");
                self.return_to_caller(frame, returned)?;
            }
        }
    }

    #[cold]
    fn numeric_fault(&mut self, error: ScalarError, pc: ExecPc) -> Fault {
        self.publish_pc(pc);
        match error {
            ScalarError::Arithmetic(ArithmeticError::Overflow) => Fault::Overflow,
            error => Fault::Numeric(error),
        }
    }
}

/// Identify the ordinary words accepted by this interpreter before linking.
pub(crate) fn supports(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::LoadImmI
            | Opcode::LoadConst
            | Opcode::LoadConstWide
            | Opcode::LoadString
            | Opcode::LoadStringWide
            | Opcode::MakeArrayScalar
            | Opcode::MakeArrayRef
            | Opcode::ArrayRepeatScalar
            | Opcode::ArrayRepeatRef
            | Opcode::ArrayGetScalar
            | Opcode::ArrayGetRef
            | Opcode::ArraySetScalar
            | Opcode::ArraySetRef
            | Opcode::StringPartsJoin
            | Opcode::DisplayString
            | Opcode::FormatBuiltin
            | Opcode::HashValue
            | Opcode::IdentityEq
            | Opcode::IdentityNotEq
            | Opcode::StringEq
            | Opcode::StringNotEq
            | Opcode::StrConcatN
            | Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef
            | Opcode::MakeClosure
            | Opcode::CallClosure
            | Opcode::MakeFuture
            | Opcode::Await
            | Opcode::HostGetFieldScalar
            | Opcode::HostGetFieldRef
            | Opcode::HostSetFieldScalar
            | Opcode::HostSetFieldRef
            | Opcode::MakeInterface
            | Opcode::UpcastInterface
            | Opcode::CallInterface
            | Opcode::MakeCellScalar
            | Opcode::MakeCellRef
            | Opcode::ReadCellScalar
            | Opcode::ReadCellRef
            | Opcode::WriteCellScalar
            | Opcode::WriteCellRef
            | Opcode::MoveRef
            | Opcode::MoveScalar
            | Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::AddI32
            | Opcode::SubI32
            | Opcode::MulI32
            | Opcode::AddI64
            | Opcode::SubI64
            | Opcode::EqI32
            | Opcode::LtI32
            | Opcode::LtI64
            | Opcode::AddI32Imm
            | Opcode::SubI32Imm
            | Opcode::MulI32Imm
            | Opcode::RemI32Imm
            | Opcode::NumericUnary
            | Opcode::NumericConvert
            | Opcode::NumericBinary
            | Opcode::NumericBinaryImm
            | Opcode::Jump
            | Opcode::JumpLong
            | Opcode::JumpBack
            | Opcode::JumpBackLong
            | Opcode::JumpIfTrue
            | Opcode::JumpIfTrueLong
            | Opcode::JumpIfFalse
            | Opcode::JumpIfFalseLong
            | Opcode::JumpIfEqI32
            | Opcode::JumpIfLtI32
            | Opcode::JumpIfLtI32Imm
            | Opcode::ForLoopI32
            | Opcode::ForLoopI64
            | Opcode::ForLoopNeI32
            | Opcode::ForLoopNeI64
            | Opcode::Switch
            | Opcode::CallDirect
            | Opcode::CallHelper
            | Opcode::CallNative
            | Opcode::MakeStruct
            | Opcode::MakeTuple
            | Opcode::MakeRange
            | Opcode::RangeBound
            | Opcode::GetTupleFieldScalar
            | Opcode::GetTupleFieldRef
            | Opcode::MakeEnum
            | Opcode::GetStructFieldRef
            | Opcode::GetStructFieldScalar
            | Opcode::SetStructFieldRef
            | Opcode::SetStructFieldScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::EnumTag
            | Opcode::TestEnumVariant
            | Opcode::ReturnUnit
            | Opcode::ReturnRef
            | Opcode::ReturnScalar
            | Opcode::Trap
    )
}
