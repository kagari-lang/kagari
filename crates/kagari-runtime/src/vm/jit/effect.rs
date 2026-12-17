//! Execute one projected effect using the current frame's rooted banks.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::ffi::c_void;

use kagari_bytecode::word::{Opcode, read::Dispatch};
use kagari_exec::abi::native_call::JIT_STATUS_OK;

use crate::vm::{
    Execution, Fault, FaultOrigin, dispatch::FrameEffect, jit::Invocation, roots::RootSite,
};

pub(super) unsafe extern "C" fn native_effect(runtime: *mut c_void, pc: usize) -> i32 {
    // SAFETY: this entry owns the activation. Generated code has published
    // all input slots and released borrowed addresses before the callback.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    state.helper(|execution, origin| {
        execution.run_jit_effect(pc, origin)?;
        Ok(JIT_STATUS_OK)
    })
}

impl Execution<'_> {
    fn run_jit_effect(&mut self, pc: usize, origin: &mut FaultOrigin) -> Result<(), Fault> {
        let frame = *self.scratch.frames.last().expect("native effect frame");
        let lease = self.frame_lease(frame).clone();
        let body = lease.body(frame.body).expect("admitted native effect body");
        let frame = self.publish_site(body.exec_pc(pc), RootSite::Inputs);
        let instruction = *body.record(frame.pc);
        #[cfg(feature = "jit-dump")]
        jit_metrics::helper(
            lease.image_id(),
            frame.body.index(),
            pc,
            instruction.opcode(),
        );
        match instruction.dispatch {
            Dispatch::GroupPayload | Dispatch::GroupRoot => {
                return self.scratch.registers(frame).group_payload(&instruction);
            }
            Dispatch::GroupField => {
                return self
                    .scratch
                    .registers(frame)
                    .wide_field(self.heap, &instruction);
            }
            Dispatch::GroupArrayGet | Dispatch::GroupArraySet => {
                return self
                    .scratch
                    .registers(frame)
                    .wide_access(self.heap, &instruction);
            }
            Dispatch::GroupMake
            | Dispatch::GroupCopy
            | Dispatch::GroupTag
            | Dispatch::MixedMake
            | Dispatch::MixedCopy
            | Dispatch::MixedTuple => {
                return Err(Fault::InvalidEntry);
            }
            _ => {}
        }
        let ref_base = frame.ref_base as usize;
        let r = |slot: u32| ref_base + slot as usize;
        match instruction.opcode() {
            Opcode::MoveRef
            | Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::ReturnUnit
            | Opcode::ReturnScalar
            | Opcode::ReturnRef => {
                return Err(Fault::InvalidEntry);
            }
            Opcode::LoadString | Opcode::LoadStringWide => {
                self.scratch.refs[r(instruction.a())] = body.literal_slot(instruction.index());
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
                if !matches!(self.dispatch_effect(frame, body)?, FrameEffect::Continue) {
                    return Err(Fault::InvalidEntry);
                }
            }
        }
        Ok(())
    }
}
