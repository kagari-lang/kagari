//! Dispatch within a verified Compact body and publish its cursor on transfers.

#[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
mod arm64;
mod effects;
mod keys;

#[cfg(feature = "debugger")]
use std::mem;

use kagari_bytecode::word::{
    Opcode::{self, JumpIfTrue, JumpIfTrueLong, ReturnRef, ReturnScalar, ReturnUnit},
    read::{
        Dispatch::{self, Word},
        PreparedInstruction,
    },
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap::ArrayKind,
    ids::FunctionRef,
    layout::transport::GroupLayout,
    numeric_exec::payload::operation::{FloatType, ScalarOperation},
    operations::LoopPredicate,
};
use kagari_types::{
    arithmetic::{ArithmeticError, IntegerBinaryOp, i32_binary, i64_binary},
    scalar::{BuiltinType, error::ScalarError},
};

#[cfg(feature = "debugger")]
use super::ReturnTo;
use super::{
    CallFrame, Execution, Fault, FaultOrigin, Returned, RunOutcome,
    call::{CallHandoff, Reply, ScriptCall},
    debug::DebugDispatch,
    futures::PendingAwait,
    interfaces::{InterfaceDispatch, InterfaceMode},
    roots::RootSite,
    strings::string_equal,
};
use crate::code::{ExecPc, PreparedFunc};
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;

pub(super) enum FrameEffect {
    Continue,
    EnteredFrame,
    Waiting(PendingAwait),
}

enum ReturnBoundary<'a> {
    Complete(Reply),
    Resume(Option<&'a PreparedFunc>),
}

impl<'image> Execution<'image> {
    pub(super) fn drive_task(
        &mut self,
        fault_origin: &mut FaultOrigin,
        debug: Option<DebugDispatch<'_, '_>>,
        fresh_frame: bool,
    ) -> Result<RunOutcome, Fault> {
        match self.drive_until_boundary(0, fault_origin, debug, fresh_frame, None, None)? {
            RunOutcome::Complete(reply) => {
                let returned = self.managed_reply(reply)?;
                self.finish(returned).map(RunOutcome::Complete)
            }
            RunOutcome::Waiting(pending) => Ok(RunOutcome::Waiting(pending)),
        }
    }

    #[inline]
    pub(super) fn run_sync(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        entry: Option<&PreparedFunc>,
    ) -> Result<Returned, Fault> {
        let reply = self.run_reply(floor, fault_origin, entry, None)?;
        self.managed_reply(reply)
    }

    #[inline]
    pub(super) fn run_reply(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        entry: Option<&PreparedFunc>,
        output: Option<GroupLayout>,
    ) -> Result<Reply, Fault> {
        match self.drive_until_boundary(floor, fault_origin, None, true, entry, output) {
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
        entry: Option<&PreparedFunc>,
        output: Option<GroupLayout>,
    ) -> Result<RunOutcome<Reply>, Fault> {
        let instrumented = debug.is_some();
        #[cfg(feature = "debugger")]
        let instrumented = instrumented || self.debugger.is_some();
        // Reentry and newly admitted children must inherit interpreter-only
        // execution even when they do not inherit the drive's observer.
        if instrumented {
            self.native = None;
        }
        let native_enabled = !instrumented && self.native_enabled(fresh_frame, entry);
        #[cfg(feature = "jit-dump")]
        let _metrics = (!native_enabled && floor == 0).then(jit_metrics::begin);
        if fresh_frame
            && let Some(returned) = self.enter_frame(native_enabled, fault_origin, entry)?
        {
            return Ok(RunOutcome::Complete(returned));
        }
        if instrumented {
            self.interpret::<true>(floor, fault_origin, debug, false, entry, output)
        } else {
            self.interpret::<false>(floor, fault_origin, None, native_enabled, entry, output)
        }
    }

    // A newly admitted frame either completes here or starts interpretation.
    // A resumed caller or parked task must never replay this selection.
    #[inline]
    fn enter_frame(
        &mut self,
        native_enabled: bool,
        fault_origin: &mut FaultOrigin,
        entry: Option<&PreparedFunc>,
    ) -> Result<Option<Reply>, Fault> {
        if native_enabled && let Some(returned) = self.invoke_machine_entry(fault_origin, entry)? {
            return Ok(Some(returned));
        }
        let frame = *self.scratch.frames.last().expect("admitted VM frame");
        let (body, mut registers) = match entry {
            Some(body) => (body, self.scratch.registers(frame)),
            None => self.scratch.frame_registers(&self.image.code, frame)?,
        };
        registers.import_inputs(self.heap, body)?;
        self.observe_interpreted();
        Ok(None)
    }

    fn interpret<const INSTRUMENTED: bool>(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        mut debug: Option<DebugDispatch<'_, '_>>,
        native_enabled: bool,
        mut entry: Option<&PreparedFunc>,
        output: Option<GroupLayout>,
    ) -> Result<RunOutcome<Reply>, Fault> {
        let observing = self.observation.is_some();
        #[cfg(feature = "debugger")]
        let mut completing_static = false;
        let (call, effect) = if INSTRUMENTED {
            (RootSite::All, RootSite::All)
        } else {
            (RootSite::Suspended, RootSite::Inputs)
        };
        let batch = {
            let eligible = !INSTRUMENTED;
            #[cfg(test)]
            let eligible = eligible && self.before_instruction.is_none();
            eligible
        };
        let needs_host_checks = !self.no_host_handles();
        let batch_dynamic = batch && !observing && self.scratch.reentry_failure.is_none();
        'frame: loop {
            // Keep only the loans across straight-line instructions. A
            // boundary that may move either bank must reacquire the frame.
            let frame = *self.scratch.frames.last().expect("active compact frame");
            let image = self.image;
            let retained = (frame.image != 0).then(|| self.resolved(frame).body.clone());
            let mut body = entry.take().unwrap_or_else(|| match &retained {
                Some(body) => body.function(),
                None => image.code.resolved(frame.body).function(),
            });
            let mut suffix = body.suffix(frame.pc);

            macro_rules! current {
                () => {
                    *self.scratch.frames.last().expect("active compact frame")
                };
            }
            // Derive an ordinal only at an observation or transfer.
            macro_rules! pc {
                () => {
                    body.position(suffix)
                };
            }
            'dispatch: loop {
                let no_reentry_failure = self.scratch.reentry_failure.is_none();
                let mut registers = self.scratch.registers(current!());
                // Bound a register loan to one frame and its non-collecting
                // operations. Transfers reacquire both banks at the top.
                loop {
                    // Continue in an active frame after a transfer. Reborrow both
                    // banks even if the same body resumes. Either Vec may have moved.
                    macro_rules! resume {
                        ($at:expr, $body:expr) => {{
                            body = $body;
                            suffix = body.suffix($at);
                            continue 'dispatch;
                        }};
                    }

                    macro_rules! advance {
                        () => {{
                            suffix = &suffix[1..];
                            continue 'dispatch;
                        }};
                    }
                    // Only non-collecting operations share the register loan.
                    // Publish its ordinal for observation, transfer, parking or
                    // faults. A taken branch selects a new suffix in this body.
                    // An observer may reenter, so the record is fetched after it
                    // and no operand is live across its call.
                    #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
                    if batch && body.values.is_none() {
                        // SAFETY: selection and resume bind both loans to this
                        // verified frame. Stepping is inactive. Retaining stores
                        // stop before mutation when Host checks may be needed.
                        // The segment returns before any enabled poll or effect.
                        suffix = unsafe {
                            arm64::advance(
                                body,
                                suffix,
                                &mut registers,
                                self.heap,
                                needs_host_checks,
                            )
                        };
                    }

                    if INSTRUMENTED {
                        #[cfg(feature = "debugger")]
                        if !mem::take(&mut completing_static) {
                            self.debug_boundary(body, pc!())?;
                        }
                        if let Some(debug) = &mut debug {
                            self.observe_dispatch(debug, body, pc!());
                        }
                        registers = self.scratch.registers(current!());
                    }
                    #[cfg(test)]
                    if self.before_instruction.is_some() {
                        self.publish_pc(pc!());
                        if let Some(observe) = &mut self.before_instruction {
                            let frame = current!();
                            observe(self.heap, self.scratch, frame, body.record(pc!()).opcode());
                        }
                        registers = self.scratch.registers(current!());
                    }
                    let instruction = suffix.first().expect("verified cursor");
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
                                Err(error) => return Err(self.numeric_fault(error.into(), pc!())),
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
                    match keys::key(instruction.dispatch) {
                        key @ (keys::IDENTITY_EQ | keys::IDENTITY_NOT_EQ) => {
                            let same = registers.refs[instruction.b() as usize]
                                == registers.refs[instruction.c() as usize];
                            scalars!(instruction.a()) =
                                u64::from(same == (key == keys::IDENTITY_EQ));
                        }
                        key @ (keys::STRING_EQ | keys::STRING_NOT_EQ) => {
                            let left = registers.refs[instruction.b() as usize];
                            let right = registers.refs[instruction.c() as usize];
                            match string_equal(self.heap, self.cancel, left, right) {
                                Ok(equal) => {
                                    scalars!(instruction.a()) =
                                        u64::from(equal == (key == keys::STRING_EQ))
                                }
                                Err(fault) => {
                                    self.publish_pc(pc!());
                                    return Err(fault);
                                }
                            }
                        }
                        keys::ADD_F64 => float64!(FloatAdd),
                        keys::MUL_F64 => float64!(FloatMul),
                        keys::SUB_F64 => float64!(FloatSub),
                        keys::DIV_F64 => float64!(FloatDiv),
                        keys::LOAD_IMM_I => {
                            scalars!(instruction.a()) = instruction.imm() as i64 as u64;
                        }
                        keys::LOAD_CONST | keys::LOAD_CONST_WIDE => {
                            scalars!(instruction.a()) = body
                                .constant_bits(instruction.index())
                                .expect("verified scalar constant");
                        }
                        keys::LOAD_STRING | keys::LOAD_STRING_WIDE => {
                            match body.load_literal(self.heap, instruction.index()) {
                                Ok((slot, _)) => registers.refs[instruction.a() as usize] = slot,
                                Err(error) => {
                                    self.publish_pc(pc!());
                                    return Err(error.into());
                                }
                            }
                        }
                        keys::MOVE_SCALAR | keys::MOVE_TO_OUT_SCALAR => {
                            scalars!(instruction.a()) = scalars!(instruction.b());
                        }
                        keys::RANGE_BOUNDS => {
                            scalars!(instruction.a()) = scalars!(instruction.b());
                            scalars!(instruction.c()) = scalars!(instruction.index());
                        }
                        keys::RANGE_OPEN_SIGNED | keys::RANGE_OPEN_UNSIGNED => {
                            poll!({
                                self.publish_pc(pc!());
                            });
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
                            scalars!(cursor + 1) =
                                limit.wrapping_sub(u64::from(before && !inclusive));
                            scalars!(cursor + 2) =
                                u64::from(before || (inclusive && first == limit));
                        }
                        keys::RANGE_YIELD => {
                            let cursor = instruction.b();
                            // Step only after a previous item below the last
                            // one. Carrier wrap from signed -1 to 0 is exact.
                            let current = scalars!(cursor).wrapping_add(scalars!(cursor + 3));
                            scalars!(cursor) = current;
                            scalars!(instruction.a()) = current;
                            scalars!(cursor + 2) = u64::from(current != scalars!(cursor + 1));
                            scalars!(cursor + 3) = 1;
                        }
                        keys::MOVE_REF | keys::MOVE_TO_OUT_REF => {
                            registers.refs[instruction.a() as usize] =
                                registers.refs[instruction.b() as usize];
                        }
                        keys::COMPONENT_MOVE | keys::COMPONENT_STAGE => {
                            registers.copy_ref(
                                body,
                                instruction.a() as usize,
                                instruction.b() as usize,
                            );
                        }
                        keys::ADD_I32 => integer!(i32_binary, Add, i32),
                        keys::ADD_I32_IMM => integer!(Add, instruction.signed_c()),
                        keys::SUB_I32 => integer!(i32_binary, Sub, i32),
                        keys::SUB_I32_IMM => integer!(Sub, instruction.signed_c()),
                        keys::MUL_I32 => integer!(i32_binary, Mul, i32),
                        keys::MUL_I32_IMM => integer!(Mul, instruction.signed_c()),
                        keys::ADD_I64 => integer!(i64_binary, Add, i64),
                        keys::SUB_I64 => integer!(i64_binary, Sub, i64),
                        keys::EQ_I32 => {
                            scalars!(instruction.a()) = u64::from(
                                (scalars!(instruction.b()) as i32)
                                    == (scalars!(instruction.c()) as i32),
                            );
                        }
                        keys::LT_I32 => {
                            scalars!(instruction.a()) = u64::from(
                                (scalars!(instruction.b()) as i32)
                                    < (scalars!(instruction.c()) as i32),
                            );
                        }
                        keys::LT_I64 => {
                            scalars!(instruction.a()) = u64::from(
                                (scalars!(instruction.b()) as i64)
                                    < (scalars!(instruction.c()) as i64),
                            );
                        }
                        keys::REM_I32_IMM => integer!(Rem, instruction.imm()),
                        keys::NUMERIC_UNARY
                        | keys::NUMERIC_CONVERT
                        | keys::NUMERIC_BINARY
                        | keys::NUMERIC_BINARY_IMM => {
                            let lhs = scalars!(instruction.b());
                            // Only register binaries read C as a slot. Unary and
                            // conversion forms require a zero byte in that lane.
                            let rhs = if instruction.dispatch == Word(Opcode::NumericBinary) {
                                scalars!(instruction.c())
                            } else {
                                instruction.signed_c() as u64
                            };
                            match body.evaluate_numeric(instruction.extension().bits(), lhs, rhs) {
                                Ok(value) => scalars!(instruction.a()) = value,
                                Err(error) => {
                                    return Err(self.numeric_fault(error, pc!()));
                                }
                            }
                        }
                        keys::JUMP | keys::JUMP_LONG => {
                            suffix = body.suffix(ExecPc::branch(instruction));
                            continue;
                        }
                        keys::JUMP_BACK | keys::JUMP_BACK_LONG => {
                            poll!({
                                self.publish_pc(pc!());
                            });
                            suffix = body.suffix(ExecPc::branch(instruction));
                            continue;
                        }
                        keys::JUMP_IF_TRUE
                        | keys::JUMP_IF_TRUE_LONG
                        | keys::JUMP_IF_FALSE
                        | keys::JUMP_IF_FALSE_LONG => {
                            let when = matches!(instruction.opcode(), JumpIfTrue | JumpIfTrueLong);
                            if (scalars!(instruction.a()) != 0) == when {
                                suffix = body.suffix(ExecPc::branch(instruction));
                                continue;
                            }
                        }
                        keys::JUMP_IF_EQ_I32 => {
                            let equal = scalars!(instruction.a()) == scalars!(instruction.b());
                            if equal != (instruction.flags_c() != 0) {
                                suffix = body.suffix(ExecPc::branch(instruction));
                                continue;
                            }
                        }
                        keys::JUMP_IF_LT_I32 | keys::JUMP_IF_LT_I32_IMM => {
                            let rhs = if instruction.dispatch == Word(Opcode::JumpIfLtI32) {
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
                        keys::FOR_LOOP_I32
                        | keys::FOR_LOOP_I64
                        | keys::FOR_LOOP_NE_I32
                        | keys::FOR_LOOP_NE_I64 => {
                            let (width, predicate) =
                                instruction.opcode().loop_control().expect("counted loop");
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
                                    self.publish_pc(pc!());
                                    *fault_origin = FaultOrigin::ForLoopBackEdge;
                                });
                                suffix = body.suffix(ExecPc::branch(instruction));
                                continue;
                            }
                        }
                        keys::SWITCH => {
                            suffix = body
                                .suffix(body.switch_target(instruction, scalars!(instruction.a())));
                            continue;
                        }
                        keys::CALL_DIRECT => {
                            let caller = self.publish_site(pc!(), call);
                            poll!({});
                            let slot = FunctionRef::new(instruction.script_target() as usize);
                            let target =
                                ScriptCall::direct(image, slot).expect("linked direct target");
                            let bases = [instruction.a(), instruction.b()];
                            if instruction.is_self_tail()
                                && !INSTRUMENTED
                                && let Some(entry) = self.restart_self_tail(
                                    caller,
                                    body,
                                    target.index,
                                    bases[1],
                                    false,
                                )
                            {
                                suffix = body.suffix(entry);
                                continue 'dispatch;
                            }
                            let result =
                                instruction.direct_result().expect("verified direct result");
                            let callee = target.body;
                            if caller.image == 0
                                && !body.needs_transfer(callee)
                                && !(native_enabled
                                    && self
                                        .select_native_entry(None, target.index, callee)
                                        .is_some())
                                && let Some(entered) = CallHandoff::new(body, caller, bases)
                                    .try_enter_direct(
                                        self.scratch,
                                        target.index,
                                        callee,
                                        result,
                                        body,
                                    )
                            {
                                if observing {
                                    self.observe_interpreted();
                                }
                                resume!(entered.pc, callee);
                            }
                            if let Some(entered) = self.admit_direct(
                                caller,
                                body,
                                instruction,
                                target,
                                !native_enabled && !observing,
                            )? {
                                resume!(entered.pc, callee);
                            }
                            break 'dispatch;
                        }
                        keys::CALL_INTERFACE => {
                            let caller = self.publish_site(pc!(), call);
                            let mode = if batch_dynamic && caller.image == 0 {
                                InterfaceMode::Batch { native_enabled }
                            } else {
                                InterfaceMode::Interpreter
                            };
                            match self.call_interface(caller, body, instruction, mode)? {
                                InterfaceDispatch::CompletedNative(_) => {
                                    advance!();
                                }
                                InterfaceDispatch::InBatch(target) => {
                                    let entered = current!();
                                    self.scratch
                                        .registers(entered)
                                        .import_inputs(self.heap, target)?;
                                    resume!(entered.pc, target);
                                }
                                InterfaceDispatch::Script => {
                                    break 'dispatch;
                                }
                            }
                        }
                        keys::CALL_CLOSURE => {
                            poll!({
                                self.publish_pc(pc!());
                            });
                            self.publish_site(pc!(), call);
                            if batch_dynamic
                                && let Some(target) =
                                    self.try_call_active_closure(body, instruction, native_enabled)?
                            {
                                let child = current!();
                                resume!(child.pc, target);
                            }
                            self.call_closure(body, instruction, false)?;
                            break 'dispatch;
                        }
                        keys::RETURN_UNIT | keys::RETURN_SCALAR | keys::RETURN_REF => {
                            let final_frame = self.scratch.frames.len() == floor + 1;
                            if !final_frame
                                && let Some((caller, target)) =
                                    self.return_local(current!(), body, instruction)
                            {
                                let Some(target) = target else {
                                    continue 'frame;
                                };
                                resume!(caller.pc, target)
                            }
                            // Initializer return resumes the same access, not a new
                            // visit. Consume this flag on exactly the next dispatch.
                            #[cfg(feature = "debugger")]
                            if INSTRUMENTED {
                                completing_static =
                                    matches!(current!().destination(), ReturnTo::Static(_));
                            }
                            match self.return_boundary(
                                pc!(),
                                body,
                                instruction,
                                final_frame,
                                output,
                            )? {
                                ReturnBoundary::Complete(reply) => {
                                    return Ok(RunOutcome::Complete(reply));
                                }
                                ReturnBoundary::Resume(None) => continue 'frame,
                                ReturnBoundary::Resume(Some(target)) => {
                                    let resumed = current!();
                                    resume!(resumed.pc, target)
                                }
                            }
                        }

                        // The current image selects the adapter.
                        keys::COMPONENT_NATIVE => {
                            self.component_native(pc!(), body, needs_host_checks, effect, call)?;
                            advance!();
                        }
                        keys::CALL_NATIVE => {
                            let linked =
                                image.native_call(instruction.extension().function_target());
                            match registers.try_native(
                                self.heap,
                                linked,
                                instruction,
                                body,
                                no_reentry_failure,
                                self.cancel,
                            ) {
                                Ok(true) => {}
                                Ok(false) => {
                                    let caller = self.publish_site(pc!(), call);
                                    self.call_native(caller, body, instruction, linked)?;
                                    advance!();
                                }
                                Err(fault) => {
                                    self.publish_site(pc!(), call);
                                    return Err(fault);
                                }
                            }
                        }
                        keys::TRAP => {
                            self.publish_pc(pc!());
                            return Err(Fault::Trap);
                        }
                        keys::GET_ENUM_PAYLOAD_REF if instruction.flags_c() != 0 => {
                            if let Err(fault) =
                                registers.project_enum_ref(body, instruction, self.heap)
                            {
                                self.publish_pc(pc!());
                                return Err(fault);
                            }
                        }
                        keys::SET_STRUCT_FIELD_REF | keys::SAFE_SET_STRUCT_FIELD_REF
                            if (!needs_host_checks || instruction.dispatch.storage_safe())
                                && registers.try_set_struct_ref(instruction, self.heap) => {}
                        keys::GET_STRUCT_FIELD_SCALAR
                        | keys::GET_STRUCT_FIELD_REF
                        | keys::GET_ENUM_PAYLOAD_SCALAR
                        | keys::GET_ENUM_PAYLOAD_REF
                        | keys::SET_STRUCT_FIELD_SCALAR
                            if registers.try_field(instruction, self.heap) => {}
                        keys::ARRAY_GET_SCALAR
                        | keys::ARRAY_GET_REF
                        | keys::ARRAY_SET_SCALAR
                        | keys::ARRAY_SET_REF
                        | keys::SAFE_ARRAY_SET_REF
                            if (instruction.dispatch != Word(Opcode::ArraySetRef)
                                || !needs_host_checks)
                                && (!matches!(
                                    instruction.opcode(),
                                    Opcode::ArrayGetRef | Opcode::ArraySetRef
                                ) || !matches!(
                                    body.array_transfer(instruction).physical(),
                                    ArrayKind::Wide | ArrayKind::Product
                                )) =>
                        {
                            if let Err(fault) = registers.array_access(self.heap, body, instruction)
                            {
                                self.publish_pc(pc!());
                                return Err(fault);
                            }
                        }
                        keys::ENUM_TAG | keys::TEST_ENUM_VARIANT
                            if registers.try_enum_tag(instruction, self.heap) => {}
                        keys::ENUM_PORTABLE
                        | keys::ENUM_TAG_ONLY
                        | keys::ENUM_SCALAR
                        | keys::ENUM_REF
                        | keys::SAFE_ENUM_REF
                        | keys::SAFE_ENUM_PORTABLE
                            if registers.try_make_enum(body, instruction, needs_host_checks) => {}
                        keys::COMPONENT_EFFECT
                        | keys::COMPONENT_SAFE_STORAGE
                        | keys::COMPONENT_WIDE_FIELD
                        | keys::COMPONENT_CLOSURE => {
                            match self.component_effect(pc!(), body, needs_host_checks, effect)? {
                                FrameEffect::Continue => advance!(),
                                FrameEffect::EnteredFrame => break 'dispatch,
                                FrameEffect::Waiting(pending) => {
                                    return Ok(RunOutcome::Waiting(pending));
                                }
                            }
                        }
                        _ => {
                            let current = self.publish_site(pc!(), effect);
                            match self.execute_effect(current, body, instruction)? {
                                FrameEffect::Continue => {
                                    advance!();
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
                    suffix = &suffix[1..];
                }
            }
            if let Some(returned) = self.enter_frame(native_enabled, fault_origin, None)? {
                let frame = *self.scratch.frames.last().expect("returning native callee");
                self.return_vm_child(frame, returned)?;
            }
        }
    }

    #[inline(never)]
    fn observe_dispatch(
        &mut self,
        debug: &mut DebugDispatch<'_, '_>,
        body: &PreparedFunc,
        pc: ExecPc,
    ) {
        self.publish_pc(pc);
        debug.observe(self, body.record(pc).original_opcode());
    }

    /// A reserve miss has not consumed the outgoing window. Cross-plan
    /// conversions can collect and must run with the caller published.
    #[inline(never)]
    fn admit_direct(
        &mut self,
        caller: CallFrame,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
        target: ScriptCall<'_, '_>,
        resume: bool,
    ) -> Result<Option<CallFrame>, Fault> {
        let bases = [instruction.a(), instruction.b()];
        let callee = target.body;
        if body.needs_transfer(callee) {
            self.prepare_arguments(caller, body, Some(callee), bases[0], 0)?;
        }
        let result = instruction.direct_result().expect("verified direct result");
        let entered = self.admit_script_call(
            body,
            CallHandoff::new(body, caller, bases),
            target,
            result,
            false,
        )?;
        if resume {
            self.scratch
                .registers(entered)
                .import_inputs(self.heap, callee)?;
            Ok(Some(entered))
        } else {
            Ok(None)
        }
    }

    #[inline(never)]
    fn return_boundary(
        &mut self,
        pc: ExecPc,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
        final_frame: bool,
        output: Option<GroupLayout>,
    ) -> Result<ReturnBoundary<'image>, Fault> {
        let returning = self.publish_pc(pc);
        let src = instruction.a() as usize;
        let returned = match instruction.dispatch {
            Word(ReturnUnit) => Returned::Unit,
            Word(ReturnScalar) => {
                Returned::Scalar(self.scratch.scalars[returning.scalar_base as usize + src])
            }
            Word(ReturnRef) => {
                if final_frame
                    && let Some(layout) = output
                    && let Some(parts) = self.vm_reply(returning, body, src, layout)?
                {
                    return Ok(ReturnBoundary::Complete(Reply::Components(parts)));
                }
                Returned::Ref(self.reference_result(returning, body, src)?)
            }
            _ => unreachable!("verified return"),
        };
        if final_frame {
            return Ok(ReturnBoundary::Complete(Reply::Value(returned)));
        }
        let (_, active) = self.return_to_caller(returning, returned)?;
        Ok(ReturnBoundary::Resume(active))
    }

    #[cold]
    #[inline(never)]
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
