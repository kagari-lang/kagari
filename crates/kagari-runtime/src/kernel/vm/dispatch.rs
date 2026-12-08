//! Dispatch within a verified Compact body and publish its cursor on transfers.

mod effects;

use std::sync::Arc;

use kagari_bytecode::compact::word::Opcode::{
    self, AddI32, AddI32Imm, AddI64, CallDirect, EqI32, Jump, JumpBack, JumpBackLong, JumpIfFalse,
    JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst, LoadConstWide, LoadImmI,
    LtI32, LtI64, MoveRef, MoveScalar, MoveToOutRef, MoveToOutScalar, MulI32, MulI32Imm, Poll,
    ReturnRef, ReturnScalar, ReturnUnit, SubI32, SubI32Imm, SubI64, Trap,
};
use kagari_exec::ids::FunctionRef;

use super::{
    Execution, Fault, FaultOrigin, Returned, RunOutcome,
    debug::DebugDispatch,
    futures::PendingAwait,
    numeric::{i32_remainder, scalar_fault},
};

enum FrameEffect {
    Continue,
    EnteredInitializer,
    EnteredFrame,
    Waiting(PendingAwait),
}

impl Execution<'_> {
    pub(super) fn drive_from(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        budget: &mut Option<usize>,
        mut debug: Option<DebugDispatch<'_, '_>>,
    ) -> Result<RunOutcome, Fault> {
        'frame: loop {
            let mut frame = *self.scratch.frames.last().expect("active compact frame");
            let image = self.image;
            let retained;
            let lease = if frame.image == 0 {
                &image.code
            } else {
                retained = Arc::clone(self.frame_lease(frame));
                &retained
            };
            let body = lease.body(frame.body).expect("linked body slot");
            let scalar_base = frame.scalar_base as usize;
            let ref_base = frame.ref_base as usize;
            let s = |slot: u32| scalar_base + slot as usize;
            let r = |slot: u32| ref_base + slot as usize;
            let mut pc = frame.word_pc();
            loop {
                // Scalar operations and branches keep the cursor local. Publish
                // it for observation, frame transfer, parking, and faults.
                // The back-edge GC poll scans the banks without using this PC.
                frame.pc = pc as u32;
                let instruction = body.instruction(pc);
                let op = instruction.opcode;
                if let Some(debug) = &mut debug {
                    self.advance(pc);
                    debug.observe(self, op);
                }
                #[cfg(test)]
                if self.before_instruction.is_some() {
                    self.advance(pc);
                    if let Some(observe) = &mut self.before_instruction {
                        observe(self.heap, self.scratch, frame, op);
                    }
                }
                let lanes = instruction.lanes;
                let ext = instruction.extension();
                match op {
                    LoadImmI => self.scratch.scalars[s(lanes.a())] = lanes.signed_bx() as u64,
                    LoadConst | LoadConstWide => {
                        self.scratch.scalars[s(lanes.a())] = body
                            .constant_bits(instruction.index())
                            .expect("verified scalar constant");
                    }
                    Opcode::LoadString | Opcode::LoadStringWide => {
                        self.scratch.refs[r(lanes.a())] = body.literal_slot(instruction.index());
                    }
                    MoveScalar | MoveToOutScalar => {
                        self.scratch.scalars[s(lanes.a())] = self.scratch.scalars[s(lanes.b())];
                    }
                    MoveRef | MoveToOutRef => {
                        self.scratch.refs[r(lanes.a())] = self.scratch.refs[r(lanes.b())];
                    }
                    AddI32 | SubI32 | MulI32 | AddI64 | SubI64 | EqI32 | LtI32 | LtI64 => {
                        self.scratch.scalars[s(lanes.a())] = arithmetic(
                            op,
                            self.scratch.scalars[s(lanes.b())],
                            self.scratch.scalars[s(lanes.c())],
                        )
                        .ok_or_else(|| self.scalar_overflow(pc))?;
                    }
                    AddI32Imm | SubI32Imm | MulI32Imm => {
                        self.scratch.scalars[s(lanes.a())] = arithmetic(
                            op,
                            self.scratch.scalars[s(lanes.b())],
                            lanes.signed_c() as u64,
                        )
                        .ok_or_else(|| self.scalar_overflow(pc))?;
                    }
                    Opcode::RemI32Imm => {
                        self.scratch.scalars[s(lanes.a())] = i32_remainder(
                            self.scratch.scalars[s(lanes.b())] as i32,
                            ext.bits() as i32,
                        )
                        .map_err(|error| {
                            self.advance(pc);
                            scalar_fault(error)
                        })?;
                    }
                    Opcode::NumericUnary | Opcode::NumericConvert | Opcode::NumericBinary => {
                        self.numeric(frame, instruction, body.numeric_site(ext.bits()))
                            .inspect_err(|_| self.advance(pc))?;
                    }
                    Jump | JumpLong => {
                        pc = frame.target(instruction.relative_offset());
                        continue;
                    }
                    JumpBack | JumpBackLong => {
                        self.poll().inspect_err(|_| self.advance(pc))?;
                        pc = frame.target(instruction.relative_offset());
                        if self.yield_after_transfer(budget) {
                            self.advance(pc);
                            return Ok(RunOutcome::Yielded);
                        }
                        continue;
                    }
                    JumpIfTrue | JumpIfTrueLong | JumpIfFalse | JumpIfFalseLong => {
                        let when = matches!(op, JumpIfTrue | JumpIfTrueLong);
                        if (self.scratch.scalars[s(lanes.a())] != 0) == when {
                            pc = frame.target(instruction.relative_offset());
                            continue;
                        }
                    }
                    Opcode::JumpIfLtI32 | Opcode::JumpIfLtI32Imm => {
                        let rhs = if op == Opcode::JumpIfLtI32 {
                            self.scratch.scalars[s(lanes.b())] as i32
                        } else {
                            lanes.signed_b()
                        };
                        let invert = lanes.flags_c() != 0;
                        if ((self.scratch.scalars[s(lanes.a())] as i32) < rhs) != invert {
                            pc = frame.target(ext.signed_offset());
                            continue;
                        }
                    }
                    Opcode::ForLoopI32 | Opcode::ForLoopI64 => {
                        if self
                            .for_loop(op, s(lanes.a()), s(lanes.b()), lanes.signed_c())
                            .inspect_err(|_| self.advance(pc))?
                        {
                            if let Err(fault) = self.poll() {
                                self.advance(pc);
                                *fault_origin = FaultOrigin::ForLoopBackEdge;
                                return Err(fault);
                            }
                            pc = frame.target(ext.signed_offset());
                            if self.yield_after_transfer(budget) {
                                self.advance(pc);
                                return Ok(RunOutcome::Yielded);
                            }
                            continue;
                        }
                    }
                    Opcode::Switch => {
                        let offset = body
                            .switch_offset(instruction.index(), self.scratch.scalars[s(lanes.a())]);
                        pc = frame.target(offset);
                        continue;
                    }
                    CallDirect => {
                        self.advance(pc);
                        self.poll()?;
                        self.call(
                            frame,
                            FunctionRef::new(ext.function_target() as usize),
                            [lanes.a(), lanes.b()],
                            ext.direct_result(lanes).expect("verified direct result"),
                            debug.is_some(),
                        )?;
                        if self.yield_after_transfer(budget) {
                            return Ok(RunOutcome::Yielded);
                        }
                        continue 'frame;
                    }
                    ReturnUnit | ReturnScalar | ReturnRef => {
                        self.advance(pc);
                        self.poll()?;
                        let returned = match op {
                            ReturnUnit => Returned::Unit,
                            ReturnScalar => Returned::Scalar(self.scratch.scalars[s(lanes.a())]),
                            ReturnRef => Returned::Ref(self.scratch.refs[r(lanes.a())]),
                            _ => unreachable!("verified return"),
                        };
                        if self.scratch.frames.len() == floor + 1 {
                            return self.finish(frame, returned).map(RunOutcome::Complete);
                        }
                        self.return_to_caller(frame, returned)?;
                        continue 'frame;
                    }
                    Poll => {
                        self.advance(pc);
                        self.poll()?;
                    }
                    Trap => {
                        self.advance(pc);
                        return Err(Fault::Trap);
                    }
                    _ => match self.dispatch_effect(frame, lease, body, instruction)? {
                        FrameEffect::Continue => {}
                        FrameEffect::EnteredInitializer => continue 'frame,
                        FrameEffect::EnteredFrame => {
                            if self.yield_after_transfer(budget) {
                                return Ok(RunOutcome::Yielded);
                            }
                            continue 'frame;
                        }
                        FrameEffect::Waiting(pending) => return Ok(RunOutcome::Waiting(pending)),
                    },
                }
                pc = instruction.next_pc;
            }
        }
    }

    #[cold]
    fn scalar_overflow(&mut self, pc: usize) -> Fault {
        self.advance(pc);
        Fault::Overflow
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

#[inline]
fn arithmetic(op: Opcode, a: u64, b: u64) -> Option<u64> {
    let (x, y) = (a as i32, b as i32);
    match op {
        AddI32 | AddI32Imm => x.checked_add(y).map(|value| value as u64),
        SubI32 | SubI32Imm => x.checked_sub(y).map(|value| value as u64),
        MulI32 | MulI32Imm => x.checked_mul(y).map(|value| value as u64),
        AddI64 => (a as i64).checked_add(b as i64).map(|value| value as u64),
        SubI64 => (a as i64).checked_sub(b as i64).map(|value| value as u64),
        EqI32 => Some(u64::from(x == y)),
        LtI32 => Some(u64::from(x < y)),
        LtI64 => Some(u64::from((a as i64) < (b as i64))),
        _ => unreachable!("verified arithmetic opcode"),
    }
}

/// Identify the ordinary words accepted by this interpreter before linking.
pub(in crate::kernel) fn supports(opcode: Opcode) -> bool {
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
