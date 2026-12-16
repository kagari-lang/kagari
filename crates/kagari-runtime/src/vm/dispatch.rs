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
    call::{CallHandoff, CallPrefix},
    debug::DebugDispatch,
    futures::PendingAwait,
    interfaces::{InterfaceDispatch, InterfaceMode},
};
use crate::code::ExecPc;

pub(super) enum FrameEffect {
    Continue,
    EnteredInitializer,
    EnteredFrame,
    Waiting(PendingAwait),
}

/// Whether the result crosses an escape boundary or stays in the VM banks.
#[derive(Clone, Copy)]
pub(super) enum ReturnBoundary {
    External,
    Internal,
}

impl Execution<'_> {
    pub(super) fn drive_from(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        debug: Option<DebugDispatch<'_, '_>>,
        fresh_frame: bool,
    ) -> Result<RunOutcome, Fault> {
        match self.drive_until_boundary(
            floor,
            ReturnBoundary::External,
            fault_origin,
            debug,
            fresh_frame,
        )? {
            RunOutcome::Complete(returned) => {
                let frame = *self.scratch.frames.last().expect("returning frame");
                self.finish(frame, returned).map(RunOutcome::Complete)
            }
            RunOutcome::Waiting(pending) => Ok(RunOutcome::Waiting(pending)),
        }
    }

    /// Drives frames above `floor`, leaving the completing frame and its banks
    /// live for the caller's return handoff.
    pub(super) fn drive_until_boundary(
        &mut self,
        floor: usize,
        boundary: ReturnBoundary,
        fault_origin: &mut FaultOrigin,
        mut debug: Option<DebugDispatch<'_, '_>>,
        mut fresh_frame: bool,
    ) -> Result<RunOutcome<Returned>, Fault> {
        let native_enabled = debug.is_none() && self.native_enabled(fresh_frame);
        let observing = self.observation.is_some();
        let batch = {
            let eligible = debug.is_none() && self.host.is_none();
            #[cfg(test)]
            let eligible = eligible && self.before_instruction.is_none();
            eligible
        };

        // Reloading a frame after a return or an await does not make it fresh.
        'frame: loop {
            if fresh_frame {
                fresh_frame = false;
                if native_enabled && let Some(returned) = self.try_run_native(fault_origin)? {
                    if self.scratch.frames.len() == floor + 1 {
                        return self.complete_boundary(returned, boundary);
                    }
                    let frame = *self.scratch.frames.last().expect("returning native frame");
                    self.return_to_caller(frame, returned)?;
                } else if observing {
                    self.observe_interpreted();
                }
            }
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
                    // verified frame. No Host or stepping hook is active.
                    // The segment returns before any enabled poll or effect.
                    suffix = unsafe { arm64::advance(body, suffix, &mut registers, self.heap) };
                }
                let pc = body.position(suffix);
                if let Some(debug) = &mut debug {
                    self.publish_pc(pc);
                    debug.observe(self, body.record(pc).opcode());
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
                let op = instruction.opcode();
                // The scalar bank as the straight-line arms reach it.
                macro_rules! scalars {
                    ($slot:expr) => {
                        registers.scalars[$slot as usize]
                    };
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
                        Opcode::NumericUnary
                        | Opcode::NumericConvert
                        | Opcode::NumericBinary
                        | Opcode::NumericBinaryImm,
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
                    Word(JumpIfTrue | JumpIfTrueLong | JumpIfFalse | JumpIfFalseLong) => {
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
                    Word(Opcode::JumpIfLtI32 | Opcode::JumpIfLtI32Imm) => {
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
                        Opcode::ForLoopI32
                        | Opcode::ForLoopI64
                        | Opcode::ForLoopNeI32
                        | Opcode::ForLoopNeI64,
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
                    Dispatch::InlineCall | Dispatch::InlineCallAndCopy | Word(CallDirect) => {
                        let caller = self.publish_pc(pc);
                        poll!({});
                        let slot =
                            FunctionRef::new(instruction.extension().function_target() as usize);
                        let bases = [instruction.a(), instruction.b()];
                        if instruction.is_self_tail()
                            && debug.is_none()
                            && let Some(entry) =
                                self.restart_self_tail(caller, body, slot, bases[1])
                        {
                            registers = self.scratch.registers(frame);
                            suffix = body.suffix(entry);
                            continue;
                        }
                        let result = instruction.direct_result().expect("verified direct result");
                        // Reuse the selected body only across this transfer.
                        // Growth, leases and native preflight stay with `call`;
                        // its fallible result carries drop glue.
                        let entered = 'direct: {
                            if caller.image != 0 {
                                break 'direct None;
                            }
                            let Some(index) = self.image.body_index(slot) else {
                                break 'direct None;
                            };
                            if native_enabled
                                && self.select_native_entry(&image.code, index).is_some()
                            {
                                break 'direct None;
                            }
                            let Some(callee) = image.code.body(index) else {
                                break 'direct None;
                            };
                            let handoff = CallHandoff::new(body, caller, bases);
                            if instruction.dispatch != Word(CallDirect)
                                && batch
                                && !observing
                                && !native_enabled
                            {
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
                                                registers.scalars[read.b() as usize] =
                                                    registers.scalars[read.c() as usize];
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
                            handoff
                                .try_enter_direct(self.scratch, index, callee, result, self.limits)
                                .map(|frame| (frame, callee))
                        };
                        if let Some((entered, callee)) = entered {
                            if observing {
                                self.observe_interpreted();
                            }
                            resume!(entered, entered.pc, callee);
                        }
                        let entered = self.call(caller, body, slot, bases, result)?;
                        fresh_frame = native_enabled || observing;
                        if fresh_frame || entered.image != 0 {
                            continue 'frame;
                        }
                        resume!(entered, entered.pc);
                    }
                    Word(Opcode::CallInterface) => {
                        let caller = self.publish_pc(pc);
                        let mode = if batch && !observing && !native_enabled && caller.image == 0 {
                            InterfaceMode::Batch
                        } else {
                            InterfaceMode::Interpreter
                        };
                        match self.call_interface(caller, instruction, mode)? {
                            InterfaceDispatch::CompletedNative(_) => {
                                registers = self.scratch.registers(frame);
                            }
                            InterfaceDispatch::Script if matches!(mode, InterfaceMode::Batch) => {
                                let entered = current!();
                                resume!(entered, entered.pc);
                            }
                            InterfaceDispatch::Script => {
                                fresh_frame = native_enabled || observing;
                                continue 'frame;
                            }
                        }
                    }
                    Word(Opcode::CallClosure) => {
                        self.publish_pc(pc);
                        poll!({});
                        if batch
                            && !observing
                            && !native_enabled
                            && self.try_call_active_closure(body, instruction)
                        {
                            let entered = current!();
                            resume!(entered, entered.pc);
                        }
                        self.call_closure(body, instruction, false)?;
                        fresh_frame = native_enabled || observing;
                        continue 'frame;
                    }
                    Word(ReturnUnit | ReturnScalar | ReturnRef) => {
                        let returned = match op {
                            ReturnUnit => Returned::Unit,
                            ReturnScalar => Returned::Scalar(scalars!(instruction.a())),
                            ReturnRef => Returned::Ref(registers.refs[instruction.a() as usize]),
                            _ => unreachable!("verified return"),
                        };

                        if self.scratch.frames.len() == floor + 1 {
                            self.publish_pc(pc);
                            return self.complete_boundary(returned, boundary);
                        }
                        // The common return stays inside the active image and
                        // addresses a caller register: pop, restore the caller's
                        // bank lengths, write the register and resume. A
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
                            let scratch = &mut self.scratch;
                            scratch.frames.pop();
                            CallHandoff::new(caller_body, caller, [0, 0]).restore(scratch);
                            let ReturnTo::Caller(result) = destination else {
                                unreachable!("caller destination")
                            };
                            match (returned, result) {
                                (Returned::Unit, ResultSlot::Unit) => {}
                                (Returned::Scalar(bits), ResultSlot::Scalar(slot)) => {
                                    scratch.scalars[caller.scalar_base as usize + slot as usize] =
                                        bits
                                }
                                (Returned::Ref(value), ResultSlot::Ref(slot)) => {
                                    scratch.refs[caller.ref_base as usize + slot as usize] = value
                                }
                                _ => unreachable!("verified return bank"),
                            }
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
                                let resumed = self.return_to_caller(returning, returned)?;
                                if resumed.image != 0 {
                                    continue 'frame;
                                }
                                resume!(resumed, resumed.pc)
                            }
                        }
                    }

                    // The current image selects the adapter.
                    Word(Opcode::CallNative) => {
                        let caller = self.publish_pc(pc);
                        self.call_native(caller, body, instruction)?;
                        registers = self.scratch.registers(frame);
                    }
                    Word(Trap) => {
                        self.publish_pc(pc);
                        return Err(Fault::Trap);
                    }
                    Word(
                        Opcode::GetStructFieldScalar
                        | Opcode::GetStructFieldRef
                        | Opcode::GetEnumPayloadRef
                        | Opcode::SetStructFieldScalar,
                    ) if registers.try_field(instruction, self.heap) => {}
                    Word(Opcode::ArrayGetScalar | Opcode::ArrayGetRef | Opcode::ArraySetScalar) => {
                        if let Err(fault) = registers.array_access(self.heap, instruction) {
                            self.publish_pc(pc);
                            return Err(fault);
                        }
                    }
                    Word(Opcode::EnumTag | Opcode::TestEnumVariant)
                        if registers.try_enum_tag(instruction, self.heap) => {}
                    Word(_) => {
                        let current = self.publish_pc(pc);
                        match self.execute_effect(current, body, instruction)? {
                            FrameEffect::Continue => {
                                registers = self.scratch.registers(frame);
                            }
                            FrameEffect::EnteredInitializer => {
                                fresh_frame = native_enabled || observing;
                                continue 'frame;
                            }
                            FrameEffect::EnteredFrame => {
                                fresh_frame = native_enabled || observing;
                                continue 'frame;
                            }
                            FrameEffect::Waiting(pending) => {
                                return Ok(RunOutcome::Waiting(pending));
                            }
                        }
                    }
                }
                suffix = remaining;
            }
        }
    }

    fn complete_boundary(
        &self,
        returned: Returned,
        boundary: ReturnBoundary,
    ) -> Result<RunOutcome<Returned>, Fault> {
        if let (ReturnBoundary::External, Returned::Ref(slot)) = (boundary, returned) {
            self.check_parkable(&[slot], false)?;
        }
        Ok(RunOutcome::Complete(returned))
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
