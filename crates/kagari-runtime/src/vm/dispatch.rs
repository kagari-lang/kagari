//! Dispatch within a verified Compact body and publish its cursor on transfers.

mod effects;

use std::sync::Arc;

use kagari_bytecode::word::Opcode::{
    self, AddI32, AddI32Imm, AddI64, CallDirect, EqI32, Jump, JumpBack, JumpBackLong, JumpIfFalse,
    JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst, LoadConstWide, LoadImmI,
    LtI32, LtI64, MoveRef, MoveScalar, MoveToOutRef, MoveToOutScalar, MulI32, MulI32Imm, Poll,
    ReturnRef, ReturnScalar, ReturnUnit, SubI32, SubI32Imm, SubI64, Trap,
};
use kagari_bytecode::word::ResultSlot;
use kagari_exec::{ids::FunctionRef, numeric_exec::payload::float_binary};
use kagari_types::scalar::error::ScalarError;

use super::{
    CallFrame, Execution, Fault, FaultOrigin, ReturnTo, Returned, RunOutcome,
    debug::DebugDispatch,
    futures::PendingAwait,
    numeric::{F64_ADD_SITE, F64_MUL_SITE, i32_remainder, reduced_remainder, scalar_fault},
};
use crate::heap::GcSlot;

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
        budget: &mut Option<usize>,
        debug: Option<DebugDispatch<'_, '_>>,
        fresh_frame: bool,
    ) -> Result<RunOutcome, Fault> {
        match self.drive_until_boundary(
            floor,
            ReturnBoundary::External,
            fault_origin,
            budget,
            debug,
            fresh_frame,
        )? {
            RunOutcome::Complete(returned) => {
                let frame = *self.scratch.frames.last().expect("returning frame");
                self.finish(frame, returned).map(RunOutcome::Complete)
            }
            RunOutcome::Waiting(pending) => Ok(RunOutcome::Waiting(pending)),
            RunOutcome::Yielded { fresh_frame } => Ok(RunOutcome::Yielded { fresh_frame }),
        }
    }

    /// Drives frames above `floor`, leaving the completing frame and its banks
    /// live for the caller's return handoff.
    pub(super) fn drive_until_boundary(
        &mut self,
        floor: usize,
        boundary: ReturnBoundary,
        fault_origin: &mut FaultOrigin,
        budget: &mut Option<usize>,
        mut debug: Option<DebugDispatch<'_, '_>>,
        mut fresh_frame: bool,
    ) -> Result<RunOutcome<Returned>, Fault> {
        let native_enabled = debug.is_none() && self.native_enabled();
        let observing = self.observation.is_some();
        // Reloading a frame after a return or a slice does not make it fresh.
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
            let frame = *self.scratch.frames.last().expect("active compact frame");
            let image = self.image;
            let retained;
            let lease = if frame.image == 0 {
                &image.code
            } else {
                retained = Arc::clone(self.frame_lease(frame));
                &retained
            };
            let mut body = lease.body(frame.body).expect("linked body slot");
            let mut scalar_base = frame.scalar_base as usize;
            let mut ref_base = frame.ref_base as usize;
            let mut pc = frame.word_pc();
            // Absolute bank positions of a register in the frame the loop is
            // running. They follow a frame switch inside the loop.
            macro_rules! s {
                ($slot:expr) => {
                    scalar_base + $slot as usize
                };
            }
            macro_rules! r {
                ($slot:expr) => {
                    ref_base + $slot as usize
                };
            }
            // Continue in `next`, a frame of the active image, at word `$at`.
            // The frame itself is read from the record again where a transfer
            // needs it, so only the body, both bases and the cursor stay live
            // across an instruction.
            macro_rules! resume {
                ($next:expr, $at:expr) => {{
                    body = image.code.body($next.body).expect("linked body slot");
                    ref_base = $next.ref_base as usize;
                    scalar_base = $next.scalar_base as usize;
                    pc = $at;
                    continue;
                }};
            }
            macro_rules! current {
                () => {
                    *self.scratch.frames.last().expect("active compact frame")
                };
            }
            loop {
                // Scalar operations and branches keep the cursor in `pc`. It is
                // published for observation, frame transfer, parking, and
                // faults; the back-edge GC poll scans the banks without it.
                // An observer may reenter, so the record is fetched after it
                // and no operand is live across its call.
                if let Some(debug) = &mut debug {
                    self.advance(pc);
                    debug.observe(self, body.instruction(pc).opcode);
                }
                #[cfg(test)]
                if self.before_instruction.is_some() {
                    self.advance(pc);
                    if let Some(observe) = &mut self.before_instruction {
                        let frame = CallFrame {
                            pc: pc as u32,
                            ..current!()
                        };
                        observe(self.heap, self.scratch, frame, body.instruction(pc).opcode);
                    }
                }
                let instruction = body.record(pc);
                let op = instruction.opcode;
                // The scalar bank as the straight-line arms reach it.
                macro_rules! scalars {
                    ($slot:expr) => {
                        self.scratch.scalars[s!($slot)]
                    };
                }
                macro_rules! checked {
                    ($value:expr) => {
                        match $value {
                            Some(value) => scalars!(instruction.a()) = value as u64,
                            None => return Err(self.scalar_overflow(pc)),
                        }
                    };
                }
                macro_rules! i32_binary {
                    ($operator:ident, immediate) => {
                        checked!(
                            (scalars!(instruction.b()) as i32).$operator(instruction.signed_c())
                        )
                    };
                    ($operator:ident, register) => {
                        checked!(
                            (scalars!(instruction.b()) as i32)
                                .$operator(scalars!(instruction.c()) as i32)
                        )
                    };
                }
                // A poll at a transfer or a back edge. `Fault` owns `Box<Fault>`
                // causes, so its drop glue is recursive and never inlined: the
                // ordinary path leaves no `Result` temporary to drop.
                macro_rules! poll {
                    ($on_fault:expr) => {
                        if self.poll_pending() {
                            if let Err(fault) = self.poll() {
                                $on_fault;
                                return Err(fault);
                            }
                        }
                    };
                }
                match op {
                    LoadImmI => {
                        scalars!(instruction.a()) = instruction.imm() as i64 as u64;
                    }
                    LoadConst | LoadConstWide => {
                        scalars!(instruction.a()) = body
                            .constant_bits(instruction.index())
                            .expect("verified scalar constant");
                    }
                    Opcode::LoadString | Opcode::LoadStringWide => {
                        self.scratch.refs[r!(instruction.a())] =
                            body.literal_slot(instruction.index());
                    }
                    MoveScalar | MoveToOutScalar => {
                        scalars!(instruction.a()) = scalars!(instruction.b());
                    }
                    MoveRef | MoveToOutRef => {
                        self.scratch.refs[r!(instruction.a())] =
                            self.scratch.refs[r!(instruction.b())];
                    }
                    AddI32 => i32_binary!(checked_add, register),
                    AddI32Imm => i32_binary!(checked_add, immediate),
                    SubI32 => i32_binary!(checked_sub, register),
                    SubI32Imm => i32_binary!(checked_sub, immediate),
                    MulI32 => i32_binary!(checked_mul, register),
                    MulI32Imm => i32_binary!(checked_mul, immediate),
                    AddI64 => checked!(
                        (scalars!(instruction.b()) as i64)
                            .checked_add(scalars!(instruction.c()) as i64)
                    ),
                    SubI64 => checked!(
                        (scalars!(instruction.b()) as i64)
                            .checked_sub(scalars!(instruction.c()) as i64)
                    ),
                    EqI32 => {
                        scalars!(instruction.a()) = u64::from(
                            (scalars!(instruction.b()) as i32)
                                == (scalars!(instruction.c()) as i32),
                        );
                    }
                    LtI32 => {
                        scalars!(instruction.a()) = u64::from(
                            (scalars!(instruction.b()) as i32) < (scalars!(instruction.c()) as i32),
                        );
                    }
                    LtI64 => {
                        scalars!(instruction.a()) = u64::from(
                            (scalars!(instruction.b()) as i64) < (scalars!(instruction.c()) as i64),
                        );
                    }
                    Opcode::RemI32Imm => {
                        let lhs = scalars!(instruction.b()) as i32;
                        let divisor = instruction.imm();
                        // A reducible divisor cannot trap. The others keep the
                        // checked remainder for their exact faults.
                        let remainder = match body.resolved(pc) {
                            0 => i32_remainder(lhs, divisor).map(|value| value as i32),
                            multiplier => Ok(reduced_remainder(lhs, divisor, multiplier)),
                        };
                        match remainder {
                            Ok(remainder) => scalars!(instruction.a()) = remainder as u64,
                            Err(error) => return Err(self.remainder_fault(error, pc)),
                        }
                    }
                    Opcode::NumericBinary if instruction.extension().bits() == F64_ADD_SITE => {
                        scalars!(instruction.a()) = float_binary::<0, false>(
                            scalars!(instruction.b()),
                            scalars!(instruction.c()),
                        )
                        .expect("f64 addition accepts any carrier bits");
                    }
                    Opcode::NumericBinary if instruction.extension().bits() == F64_MUL_SITE => {
                        scalars!(instruction.a()) = float_binary::<2, false>(
                            scalars!(instruction.b()),
                            scalars!(instruction.c()),
                        )
                        .expect("f64 multiplication accepts any carrier bits");
                    }
                    Opcode::NumericUnary | Opcode::NumericConvert | Opcode::NumericBinary => {
                        self.numeric(CallFrame {
                            pc: pc as u32,
                            ..current!()
                        })
                        .inspect_err(|_| self.advance(pc))?;
                    }
                    Jump | JumpLong => {
                        pc = target(pc, instruction.relative_offset());
                        continue;
                    }
                    JumpBack | JumpBackLong => {
                        poll!({ self.advance(pc) });
                        pc = target(pc, instruction.relative_offset());
                        if self.yield_after_transfer(budget) {
                            self.advance(pc);
                            return Ok(RunOutcome::Yielded { fresh_frame: false });
                        }
                        continue;
                    }
                    JumpIfTrue | JumpIfTrueLong | JumpIfFalse | JumpIfFalseLong => {
                        let when = matches!(op, JumpIfTrue | JumpIfTrueLong);
                        if (scalars!(instruction.a()) != 0) == when {
                            pc = target(pc, instruction.relative_offset());
                            continue;
                        }
                    }
                    Opcode::JumpIfLtI32 | Opcode::JumpIfLtI32Imm => {
                        let rhs = if op == Opcode::JumpIfLtI32 {
                            scalars!(instruction.b()) as i32
                        } else {
                            instruction.signed_b()
                        };
                        let invert = instruction.flags_c() != 0;
                        if ((scalars!(instruction.a()) as i32) < rhs) != invert {
                            pc = target(pc, instruction.relative_offset());
                            continue;
                        }
                    }
                    Opcode::ForLoopI32 | Opcode::ForLoopI64 => {
                        // The checked update commits before the edge is tested.
                        let index = s!(instruction.a());
                        let step = instruction.signed_c();
                        let bank = &mut self.scratch.scalars;
                        let next = if op == Opcode::ForLoopI32 {
                            (bank[index] as i32)
                                .checked_add(step)
                                .map(|value| value as u64)
                        } else {
                            (bank[index] as i64)
                                .checked_add(i64::from(step))
                                .map(|value| value as u64)
                        };
                        let Some(next) = next else {
                            return Err(self.scalar_overflow(pc));
                        };
                        bank[index] = next;
                        if (next as i64) < (bank[s!(instruction.b())] as i64) {
                            poll!({
                                self.advance(pc);
                                *fault_origin = FaultOrigin::ForLoopBackEdge;
                            });
                            pc = target(pc, instruction.relative_offset());
                            if self.yield_after_transfer(budget) {
                                self.advance(pc);
                                return Ok(RunOutcome::Yielded { fresh_frame: false });
                            }
                            continue;
                        }
                    }
                    Opcode::Switch => {
                        let offset =
                            body.switch_offset(instruction.index(), scalars!(instruction.a()));
                        pc = target(pc, offset);
                        continue;
                    }
                    CallDirect => {
                        self.advance(pc);
                        poll!({});
                        let slot =
                            FunctionRef::new(instruction.extension().function_target() as usize);
                        let bases = [instruction.a(), instruction.b()];
                        if instruction.is_self_tail()
                            && debug.is_none()
                            && let Some(entry) =
                                self.restart_self_tail(current!(), body, slot, bases[1])
                        {
                            if self.yield_after_transfer(budget) {
                                return Ok(RunOutcome::Yielded { fresh_frame: false });
                            }
                            pc = entry;
                            continue;
                        }
                        let result = instruction.direct_result().expect("verified direct result");
                        // The common entry needs no handoff record: the caller
                        // runs the active image, the callee takes no lease and
                        // fits the storage admitted before. Growth, faults, and
                        // native preflight stay with `call`. Only options appear
                        // here: a `Result` temporary carries drop glue.
                        let entered = 'direct: {
                            let caller = current!();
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
                            let [ref_users, scalar_users] =
                                [callee.ref_param_count, callee.scalar_param_count];
                            // A zero-length window need not lie in the outgoing bank.
                            let [ref_base, scalar_base] = [
                                caller.ref_base as usize
                                    + if ref_users == 0 {
                                        body.total_refs
                                    } else {
                                        bases[0] as usize
                                    },
                                caller.scalar_base as usize
                                    + if scalar_users == 0 {
                                        body.total_scalars
                                    } else {
                                        bases[1] as usize
                                    },
                            ];
                            let ends = [
                                ref_base + callee.total_refs + callee.max_out_refs,
                                scalar_base + callee.total_scalars + callee.max_out_scalars,
                            ];
                            if !self.scratch.admits(ends, self.limits) {
                                break 'direct None;
                            }
                            // Admission bounds both ends, and with them both
                            // bases, by `u32::MAX`.
                            let entered = CallFrame {
                                body: index,
                                pc: callee.entry_pc,
                                ref_base: ref_base as u32,
                                scalar_base: scalar_base as u32,
                                image: 0,
                                destination: CallFrame::to_caller(result),
                            };
                            let ref_outgoing = caller.ref_base as usize + body.total_refs;
                            let scratch = &mut self.scratch;
                            scratch.set_ref_end(ends[0]);
                            scratch.set_scalar_end(ends[1]);
                            scratch.refs[ref_outgoing..ref_base].fill(GcSlot::NULL);
                            scratch.refs[ref_base + ref_users..].fill(GcSlot::NULL);
                            scratch.frames.push(entered);
                            break 'direct Some(entered);
                        };
                        let entered = match entered {
                            Some(entered) => entered,
                            None => {
                                let entered = self.call(
                                    CallFrame {
                                        pc: pc as u32,
                                        ..current!()
                                    },
                                    body,
                                    slot,
                                    bases,
                                    result,
                                )?;
                                fresh_frame = native_enabled || observing;
                                entered
                            }
                        };
                        if self.yield_after_transfer(budget) {
                            return Ok(RunOutcome::Yielded { fresh_frame: true });
                        }
                        if fresh_frame || entered.image != 0 {
                            continue 'frame;
                        }
                        if observing {
                            self.observe_interpreted();
                        }
                        resume!(entered, entered.word_pc());
                    }
                    Opcode::CallClosure => {
                        self.advance(pc);
                        poll!({});
                        let entered_in_loop = !native_enabled
                            && debug.is_none()
                            && self.try_call_active_closure(body, instruction);
                        if !entered_in_loop {
                            self.call_closure(body, instruction, false)?;
                            fresh_frame = native_enabled || observing;
                        }
                        if self.yield_after_transfer(budget) {
                            return Ok(RunOutcome::Yielded { fresh_frame: true });
                        }
                        if !entered_in_loop {
                            continue 'frame;
                        }
                        if observing {
                            self.observe_interpreted();
                        }
                        let entered = current!();
                        resume!(entered, entered.word_pc());
                    }
                    ReturnUnit | ReturnScalar | ReturnRef => {
                        self.advance(pc);
                        poll!({});
                        let returned = match op {
                            ReturnUnit => Returned::Unit,
                            ReturnScalar => {
                                Returned::Scalar(self.scratch.scalars[s!(instruction.a())])
                            }
                            ReturnRef => Returned::Ref(self.scratch.refs[r!(instruction.a())]),
                            _ => unreachable!("verified return"),
                        };
                        if self.scratch.frames.len() == floor + 1 {
                            return self.complete_boundary(returned, boundary);
                        }
                        // The common return stays inside the active image and
                        // addresses a caller register: pop, restore the caller's
                        // bank lengths, write the register and resume. A
                        // retained lease or a static destination keeps the
                        // general path.
                        let resumed = 'returned: {
                            let returning = current!();
                            let destination = returning.destination();
                            if returning.image != 0 || !matches!(destination, ReturnTo::Caller(_)) {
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
                            let [ref_outgoing, scalar_outgoing] = [
                                caller.ref_base as usize + caller_body.total_refs,
                                caller.scalar_base as usize + caller_body.total_scalars,
                            ];
                            let scratch = &mut self.scratch;
                            scratch.frames.pop();
                            scratch.set_ref_end(ref_outgoing + caller_body.max_out_refs);
                            scratch.refs[ref_outgoing..].fill(GcSlot::NULL);
                            scratch.set_scalar_end(scalar_outgoing + caller_body.max_out_scalars);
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
                            let at = caller.word_pc();
                            let next = caller_body.instruction(at).next_pc(at);
                            scratch
                                .frames
                                .last_mut()
                                .expect("surviving compact caller")
                                .pc = next as u32;
                            break 'returned Some((caller, next));
                        };
                        match resumed {
                            Some((caller, next)) => resume!(caller, next),
                            None => {
                                // Only a frame of the active image can be resumed
                                // without reloading a retained lease.
                                let resumed = self.return_to_caller(current!(), returned)?;
                                if resumed.image != 0 {
                                    continue 'frame;
                                }
                                resume!(resumed, resumed.word_pc())
                            }
                        }
                    }
                    Poll => {
                        self.advance(pc);
                        poll!({});
                    }
                    Trap => {
                        self.advance(pc);
                        return Err(Fault::Trap);
                    }
                    Opcode::GetStructFieldScalar
                    | Opcode::GetStructFieldRef
                    | Opcode::SetStructFieldScalar
                        if self.try_struct_field(body, instruction, ref_base, scalar_base) => {}
                    Opcode::ArrayGetScalar | Opcode::ArrayGetRef | Opcode::ArraySetScalar
                        if self.try_array_access(instruction, ref_base, scalar_base) => {}
                    Opcode::EnumTag | Opcode::TestEnumVariant
                        if self.try_enum_tag(body, instruction, ref_base, scalar_base) => {}
                    _ => {
                        let current = current!();
                        let epoch = self.frame_lease(current).epoch();
                        match self.dispatch_effect(
                            CallFrame {
                                pc: pc as u32,
                                ..current
                            },
                            epoch,
                            body,
                        )? {
                            FrameEffect::Continue => {}
                            FrameEffect::EnteredInitializer => {
                                fresh_frame = native_enabled || observing;
                                continue 'frame;
                            }
                            FrameEffect::EnteredFrame => {
                                if self.yield_after_transfer(budget) {
                                    return Ok(RunOutcome::Yielded { fresh_frame: true });
                                }
                                fresh_frame = native_enabled || observing;
                                continue 'frame;
                            }
                            FrameEffect::Waiting(pending) => {
                                return Ok(RunOutcome::Waiting(pending));
                            }
                        }
                    }
                }
                pc = instruction.next_pc(pc);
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
    fn scalar_overflow(&mut self, pc: usize) -> Fault {
        self.advance(pc);
        Fault::Overflow
    }

    #[cold]
    fn remainder_fault(&mut self, error: ScalarError, pc: usize) -> Fault {
        self.advance(pc);
        scalar_fault(error)
    }

    #[inline]
    fn yield_after_transfer(&self, budget: &mut Option<usize>) -> bool {
        let Some(remaining) = budget else {
            return false;
        };
        *remaining = remaining.saturating_sub(1);
        *remaining == 0 && !self.in_static_initializer()
    }
}

/// Jump to the instruction `offset` words from the one at `pc`.
///
/// The verifier proves that the sum is a logical start in the same body.
fn target(pc: usize, offset: i64) -> usize {
    (pc as i64 + offset) as usize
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
            | Opcode::Jump
            | Opcode::JumpLong
            | Opcode::JumpBack
            | Opcode::JumpBackLong
            | Opcode::JumpIfTrue
            | Opcode::JumpIfTrueLong
            | Opcode::JumpIfFalse
            | Opcode::JumpIfFalseLong
            | Opcode::JumpIfLtI32
            | Opcode::JumpIfLtI32Imm
            | Opcode::ForLoopI32
            | Opcode::ForLoopI64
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
            | Opcode::MakeResultErr
            | Opcode::MakeErrResidual
            | Opcode::ForwardErrOrigin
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
            | Opcode::Poll
            | Opcode::Trap
    )
}
