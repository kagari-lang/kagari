//! Execute one projected effect using the current frame's rooted banks.

use std::ffi::c_void;

use kagari_bytecode::word::Opcode;
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    jit::{ABSENT_SCALAR, EffectScalars},
};

use crate::vm::{Execution, Fault, FaultOrigin, dispatch::FrameEffect, jit::Invocation};

pub(super) unsafe extern "C" fn native_effect(
    runtime: *mut c_void,
    pc: usize,
    packet: *mut EffectScalars,
) -> i32 {
    // SAFETY: this entry owns the invocation and the fully initialized packet
    // in its native frame. Neither pointer escapes or aliases Scratch.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let packet = unsafe { &mut *packet };
    state.helper(|execution, origin| {
        execution.run_jit_effect(pc, packet, origin)?;
        Ok(JIT_STATUS_OK)
    })
}

impl Execution<'_> {
    fn run_jit_effect(
        &mut self,
        pc: usize,
        packet: &mut EffectScalars,
        origin: &mut FaultOrigin,
    ) -> Result<(), Fault> {
        self.advance(pc);
        let frame = *self.scratch.frames.last().expect("native effect frame");
        let lease = self.frame_lease(frame).clone();
        let body = lease.body(frame.body).expect("admitted native effect body");
        let instruction = body.instruction(pc);
        let scalar_base = frame.scalar_base as usize;
        let scalar_slot = |slot: u32| match slot {
            ABSENT_SCALAR => Ok(None),
            slot if (slot as usize) < body.local_scalars => Ok(Some(scalar_base + slot as usize)),
            _ => Err(Fault::InvalidEntry),
        };
        let output = scalar_slot(packet.output)?;
        for (slot, value) in packet.inputs.into_iter().zip(packet.values) {
            if let Some(slot) = scalar_slot(slot)? {
                self.scratch.scalars[slot] = value;
            }
        }

        let ref_base = frame.ref_base as usize;
        let r = |slot: u32| ref_base + slot as usize;
        match instruction.opcode() {
            Opcode::ReturnUnit | Opcode::ReturnScalar | Opcode::ReturnRef => {
                return Err(Fault::InvalidEntry);
            }
            Opcode::LoadString | Opcode::LoadStringWide => {
                self.scratch.refs[r(instruction.a())] = body.literal_slot(instruction.index());
            }
            Opcode::MoveRef | Opcode::MoveToOutRef => {
                self.scratch.refs[r(instruction.a())] = self.scratch.refs[r(instruction.b())];
            }
            Opcode::MoveToOutScalar => {
                let s = |slot: u32| scalar_base + slot as usize;
                self.scratch.scalars[s(instruction.a())] = self.scratch.scalars[s(instruction.b())];
            }
            op @ (Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef) => {
                let floor = self.scratch.frames.len();
                let (slot, reg) = (instruction.index(), instruction.a());
                if !self.access_static(frame, op, slot, reg, true)? {
                    self.finish_jit_child(floor, origin)?;
                    // The initializer committed its cell, not the parked access.
                    // Do not replay generated code or rematerialize store inputs.
                    if !self.access_static(frame, op, slot, reg, true)? {
                        return Err(Fault::InvalidEntry);
                    }
                }
            }
            _ => {
                // Projected effects complete in this frame. Calls and the
                // retryable static access use their own continuation paths.
                if !matches!(
                    self.dispatch_effect(frame, lease.epoch(), body)?,
                    FrameEffect::Continue
                ) {
                    return Err(Fault::InvalidEntry);
                }
            }
        }
        if let Some(slot) = output {
            packet.result = self.scratch.scalars[slot];
        }
        Ok(())
    }
}
