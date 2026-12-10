//! Execute one projected effect using the current frame's rooted banks.

use std::ffi::c_void;

use kagari_bytecode::word::Opcode;
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    jit::{ABSENT_SCALAR, EffectScalars},
};

use crate::vm::{Execution, Fault, dispatch::FrameEffect, jit::Invocation};

pub(super) unsafe extern "C" fn native_effect(
    runtime: *mut c_void,
    pc: usize,
    packet: *mut EffectScalars,
) -> i32 {
    // SAFETY: this entry owns the invocation and the fully initialized packet
    // in its native frame. Neither pointer escapes or aliases Scratch.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let packet = unsafe { &mut *packet };
    state.helper(|execution, _| {
        execution.run_jit_effect(pc, packet)?;
        Ok(JIT_STATUS_OK)
    })
}

impl Execution<'_> {
    fn run_jit_effect(&mut self, pc: usize, packet: &mut EffectScalars) -> Result<(), Fault> {
        self.advance(pc);
        let frame = *self.scratch.frames.last().expect("native effect frame");
        let lease = self.frame_lease(frame).clone();
        let body = lease.body(frame.body).expect("admitted native effect body");
        let instruction = body.instruction(pc);
        let scalar_base = frame.scalar_base as usize;
        let scalar_slot = |slot: u32| match slot {
            ABSENT_SCALAR => Ok(None),
            slot if (slot as usize) < body.total_scalars => Ok(Some(scalar_base + slot as usize)),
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
        match instruction.opcode {
            Opcode::ReturnRef => self.poll()?,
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
            _ => {
                // The projection admits only synchronous, non-reentrant heap
                // effects here, not calls, static initialization or suspension.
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
