//! Execute one projected effect using the current frame's rooted banks.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{ffi::c_void, ptr};

use crate::{
    code::ClosureTarget,
    vm::aggregate::{TailAllocation, require_variant},
};
use kagari_bytecode::{verify::groups::Action, word::Opcode};
use kagari_exec::{
    abi::{
        native_call::{JIT_STATUS_INVALID_RUNTIME, JIT_STATUS_OK},
        representation::SlotBank,
    },
    jit::origins::Transition,
};

use crate::vm::{
    Execution, Fault, FaultOrigin, ReturnTo, arrays::Element, dispatch::FrameEffect,
    jit::Invocation, roots::RootSite,
};

pub(super) unsafe extern "C" fn native_effect(runtime: *mut c_void, pc: usize) -> i32 {
    // SAFETY: this entry owns the activation. Generated code has published
    // all input slots and released borrowed addresses before the callback.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let mut base = ptr::null();
    let Ok(word) = u32::try_from(pc) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    let status = state.helper(Some(Transition::Effect(word)), |execution, origin, _| {
        execution.run_jit_effect(pc, origin, &mut base)?;
        Ok(JIT_STATUS_OK)
    });
    // Publish the one-shot result only after the helper renewed the banks.
    if status == JIT_STATUS_OK {
        state.banks.literal_base = base;
    }
    status
}

impl Execution<'_> {
    pub(in crate::vm) fn run_jit_effect(
        &mut self,
        pc: usize,
        origin: &mut FaultOrigin,
        base: &mut *const u8,
    ) -> Result<(), Fault> {
        let frame = *self.scratch.frames.last().expect("native effect frame");
        let retained = (frame.image != 0).then(|| self.resolved(frame).capture());
        let lease = retained.as_ref().map_or_else(
            || self.image.code.resolved(frame.body),
            |selection| selection.resolved(),
        );
        let body = lease.function();
        let frame = self.publish_site(body.exec_pc(pc), RootSite::Inputs);
        let (instruction, transfer) = body.native_site(frame.pc);
        #[cfg(feature = "jit-dump")]
        jit_metrics::helper(
            lease.descriptors.image_id(),
            frame.body.index(),
            pc,
            instruction.opcode(),
        );
        match transfer {
            Some(
                action @ (Action::Payload { src, tag, .. } | Action::RootPayload { src, tag, .. }),
            ) => {
                let regs = self.scratch.registers(frame);
                let actual = u16::try_from(regs.scalars[src as usize])
                    .map_err(|_| Fault::InvalidAggregateLayout)?;
                require_variant(tag, actual)?;
                match action {
                    Action::RootPayload { root, dst, .. } => {
                        regs.refs[dst as usize] = regs.refs[root as usize]
                    }
                    Action::Payload {
                        offset, dst, width, ..
                    } => {
                        let first = src as usize + usize::from(offset);
                        regs.scalars
                            .copy_within(first..first + usize::from(width), dst as usize);
                    }
                    _ => unreachable!(),
                }
                return Ok(());
            }
            Some(Action::FieldGroup {
                home,
                offset,
                layout,
            }) => {
                return self.scratch.registers(frame).wide_field(
                    self.heap,
                    &instruction,
                    home,
                    usize::from(offset),
                    layout.width(),
                );
            }
            Some(Action::ArrayGroup { home, .. }) => {
                let repeat = instruction.opcode() == Opcode::ArrayRepeatRef;
                let storage = if repeat {
                    body.array_storage(instruction.a())
                } else {
                    body.array_transfer(&instruction)
                };
                let element = Element::split(&lease.descriptors.storage_layouts, storage)
                    .ok_or(Fault::InvalidEntry)?;
                return if repeat {
                    self.repeat_split(frame, &instruction, home, element)
                } else {
                    self.scratch.registers(frame).split_access(
                        self.heap,
                        &instruction,
                        home,
                        element,
                    )
                };
            }
            Some(Action::ArrayLiteral { base, .. }) => {
                return self.make_array(
                    frame,
                    instruction.a(),
                    base.into(),
                    instruction.extension().bits(),
                    SlotBank::Scalar,
                );
            }
            Some(Action::Window { base, keep_refs }) => {
                let bases = [if keep_refs { instruction.a() } else { 0 }, base.into()];
                let ext = instruction.extension();
                match instruction.opcode() {
                    Opcode::MakeStruct => {
                        let Some(storage) = body.mapped_struct(ext.bits()) else {
                            return Err(Fault::InvalidEntry);
                        };
                        let object = self.construct_tail(
                            frame,
                            bases,
                            TailAllocation::Struct(lease.descriptors.epoch()),
                            storage.counts,
                        )?;
                        self.publish_tail(frame, instruction.c(), object);
                        return Ok(());
                    }
                    Opcode::MakeClosure => {
                        return self.make_closure(
                            frame,
                            instruction.c(),
                            bases,
                            ClosureTarget::decode(instruction),
                        );
                    }
                    _ => return Err(Fault::InvalidEntry),
                }
            }
            Some(Action::Cell { home, layout }) => {
                return self.scalar_cell(frame, &instruction, home as usize, layout.width());
            }
            Some(_) => return Err(Fault::InvalidEntry),
            None => {}
        }
        let ref_base = frame.ref_base as usize;
        let r = |slot: u32| ref_base + slot as usize;
        match instruction.opcode() {
            Opcode::CallNative if self.can_copy_slice(frame, instruction) => {
                return self.finish_slice::<true>(frame, instruction);
            }
            Opcode::MoveRef
            | Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::ReturnUnit
            | Opcode::ReturnScalar
            | Opcode::ReturnRef => {
                return Err(Fault::InvalidEntry);
            }
            Opcode::LoadString | Opcode::LoadStringWide => {
                (self.scratch.refs[r(instruction.a())], *base) =
                    body.load_literal(self.heap, instruction.index())?;
            }
            Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef => {
                let floor = self.scratch.frames.len();
                if !self.access_static(frame, &instruction, body, true)? {
                    let value = self.run_sync(floor, origin, None)?;
                    let child = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
                    let ReturnTo::Static(slot) = child.destination() else {
                        return Err(Fault::InvalidEntry);
                    };
                    self.finish_static(slot, value)?;
                    self.release_child(child, self.call_handoff(frame, [0, 0]));
                    // The initializer committed its cell, not the parked access.
                    // Do not replay generated code or rematerialize store inputs.
                    if !self.access_static(frame, &instruction, body, true)? {
                        return Err(Fault::InvalidEntry);
                    }
                }
            }
            _ => {
                // Projected effects complete in this frame. Calls and the
                // retryable static access use their own continuation paths.
                if !matches!(
                    self.execute_effect(frame, body, &instruction)?,
                    FrameEffect::Continue
                ) {
                    return Err(Fault::InvalidEntry);
                }
            }
        }
        Ok(())
    }
}
