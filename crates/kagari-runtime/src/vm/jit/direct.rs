//! Materialize a pending same-image chain before its first Runtime
//! operation. Roots stay in place. Only the innermost scalar stage is live.
use super::{Invocation, scalar_trap};
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use crate::{
    code::BodyIndex,
    heap::GcSlot,
    vm::{CallFrame, Execution, Fault, FaultOrigin, call::CallHandoff},
};
use kagari_bytecode::word::Opcode;
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    ids::FunctionRef,
    jit::{JitImage, JitTrapOrigin, ScalarTrap, ScalarWindow},
};
use std::{ffi::c_void, mem::MaybeUninit, slice};

const _: () = assert!(align_of::<CallFrame>() >= align_of::<u32>());

/// Materialize parked calls before collecting or growing either bank.
///
/// # Safety
/// The admitted PCs occupy the high end of spare frame storage, one per
/// call in entry order. Every child's root locals and the youngest
/// outgoing window are initialized. Skipped ancestor suffixes become
/// null below before any root length can grow. The executing instruction
/// has initialized precisely the nonempty `inputs` at `staged`, the
/// published frame's outgoing base. They are sorted, disjoint and in
/// bounds for the youngest frame. No allocation may move until commit.
pub(super) unsafe fn publish(
    sites: *const u32,
    count: usize,
    staged: *const u64,
    inputs: [ScalarWindow; 2],
    image: Option<&JitImage>,
    e: &mut Execution<'_>,
) -> Result<(), Fault> {
    let scratch = &mut *e.scratch;
    let depth = scratch.frames.len();
    let mut caller = *scratch.frames.last().ok_or(Fault::InvalidEntry)?;
    let mut ends = [scratch.refs.len(), scratch.scalars.len()];
    if count == 0 || caller.image != 0 || !scratch.admits_depth(ends, e.limits, count) {
        return Err(Fault::InvalidEntry);
    }
    let slots = scratch.frames.as_mut_ptr().wrapping_add(depth - 1);
    let owner = &e.image.code;
    for i in 0..count {
        let from = owner.body(caller.body).ok_or(Fault::InvalidEntry)?;
        // SAFETY: the top frame is already live. Each additional frame
        // written at the low end leaves at least one word at the high
        // end per remaining spare slot, preserving all unread PCs.
        let pc = unsafe { sites.add(i).read() };
        caller.pc = from.exec_pc(pc as usize);
        let op = from.record(caller.pc);
        let (index, bases, result) = match op.opcode() {
            Opcode::CallDirect => {
                let target = FunctionRef::new(op.extension().function_target() as usize);
                (
                    e.image.body_index(target),
                    [op.a(), op.b()],
                    op.direct_result(),
                )
            }
            Opcode::CallClosure => {
                // The suspended caller retains the exact receiver. No
                // collection or adoption can intervene before publication.
                let index = caller.ref_base as usize + op.a() as usize;
                if index >= ends[0] {
                    return Err(Fault::InvalidEntry);
                }
                // SAFETY: the active caller or its admitted native parent
                // initialized this local. It may still be in spare capacity.
                let slot = unsafe { scratch.refs.as_ptr().add(index).read() };
                (
                    // SAFETY: the parked caller still roots its live receiver.
                    unsafe { e.heap.generated_target(slot, e.image.image_id()) },
                    [op.b(), op.c()],
                    op.extension().closure_result(),
                )
            }
            _ => return Err(Fault::InvalidEntry),
        };
        let index = index.ok_or(Fault::InvalidEntry)?;
        let result = result.ok_or(Fault::InvalidEntry)?;
        let body = owner.body(index).ok_or(Fault::InvalidEntry)?;
        let handoff = CallHandoff::new(from, caller, bases);
        let (frame, next, skipped) = handoff
            .direct_frame(scratch, index, body, result, e.limits)
            .ok_or(Fault::InvalidEntry)?;
        // The receiver has selected the target and the child owns the
        // inputs. Clear dead locals before the first possible collection.
        // Never extend these masks into a descendant's overlapping bank.
        if let Some(roots) = image
            .and_then(|image| image.entry(caller.body.index() as usize))
            .and_then(|entry| entry.suspended())
        {
            let start = caller.ref_base as usize;
            let base = scratch.refs.as_mut_ptr().wrapping_add(start);
            // SAFETY: the admitted caller initialized all local roots.
            // A pending prefix can extend into spare storage. Publication
            // owns it exclusively until the callback resumes generated code.
            let locals = unsafe { slice::from_raw_parts_mut(base, from.local_refs) };
            for (slots, live) in locals.chunks_mut(64).zip(roots.masks(pc)) {
                for (bit, slot) in slots.iter_mut().enumerate() {
                    if live & (1 << bit) == 0 {
                        *slot = GcSlot::NULL;
                    }
                }
            }
        }
        // A child tail may already contain its running descendant's inputs.
        for slot in skipped {
            // SAFETY: admission bounds the base and all preceding slots.
            unsafe { scratch.refs.as_mut_ptr().add(slot).write(GcSlot::NULL) };
        }
        // SAFETY: this pointer starts at the existing top. Physical admission
        // reserves count additional frames without any reallocation.
        unsafe { slots.add(i).write(caller) };
        caller = frame;
        ends = next;
    }
    // Only this operation's inputs need physical storage. Any partial
    // outgoing arguments survive a non-consuming effect in native SSA.
    // SAFETY: direct_frame admitted the youngest extent. The original
    // outgoing base never exceeds the youngest scalar base.
    unsafe {
        publish_scalars(
            &mut scratch.scalars,
            staged,
            inputs,
            caller.scalar_base as usize,
            ends[1],
        );
    }
    // SAFETY: every local prefix, intervening gap and the youngest
    // outgoing suffix are initialized. A wider descendant can extend
    // beyond the ends of all its ancestors.
    unsafe {
        slots.add(count).write(caller);
        scratch.frames.set_len(depth + count);
        scratch.refs.set_len(ends[0]);
    }
    e.publish_guards(depth);
    Ok(())
}

/// # Safety
/// `base..end` is admitted in this allocation. The stage starts no later
/// than `base`. Its nonempty input ranges are initialized, ordered,
/// disjoint and fit the admitted extent at both origins.
unsafe fn publish_scalars(
    scalars: &mut Vec<u64>,
    staged: *const u64,
    inputs: [ScalarWindow; 2],
    base: usize,
    end: usize,
) {
    let ranges = inputs.into_iter().filter(|input| input.count != 0);
    let words = scalars.as_mut_ptr();
    // Moving a lower range first could overwrite the higher source.
    // Even the gap preceding the child may still contain an input.
    for input in ranges.clone().rev() {
        let offset = usize::from(input.base);
        // SAFETY: both ranges are admitted. copy permits overlap.
        unsafe {
            words
                .add(base + offset)
                .copy_from(staged.add(offset), usize::from(input.count));
        }
    }
    let len = scalars.len();
    let added = &mut scalars.spare_capacity_mut()[..end.saturating_sub(len)];
    let mut cursor = 0;
    for input in ranges {
        let start = base + usize::from(input.base);
        added[cursor..start.saturating_sub(len)].fill(MaybeUninit::new(0));
        cursor = (start + usize::from(input.count)).saturating_sub(len);
    }
    added[cursor..].fill(MaybeUninit::new(0));
    // SAFETY: the retained prefix was initialized. Every new word was
    // either copied from a live operand or initialized in a gap above.
    unsafe { scalars.set_len(end) };
}

/// Complete a previously materialized child or record an exact trap.
///
/// # Safety
/// The caller passes its active invocation and the exact child control
/// word. A trap without a child frame names the selected same-image body
/// and its caller's word. All pending ancestors are ready for publication.
pub(super) unsafe extern "C" fn finish(runtime: *mut c_void, control: u64, result: u64) -> i32 {
    // SAFETY: generated code releases the invocation for this callback.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| c.finishes += 1);
    state.helper(|e, origin| {
        let status = (control >> 32) as i32;
        if let Some((trap, word)) = ScalarTrap::from_status(status) {
            if let Some(site) = JitTrapOrigin::decode(result) {
                *origin = private_trap(e, site, word)?;
            } else {
                e.advance(word);
            }
            return Err(scalar_trap(trap));
        }
        if status != JIT_STATUS_OK {
            return Err(Fault::InvalidEntry);
        }
        let Some(&child) = e.scratch.frames.last() else {
            return Err(Fault::InvalidEntry);
        };
        let Some(body) = e.image.code.body(child.body) else {
            return Err(Fault::InvalidEntry);
        };
        let value = e.return_from_jit(body, control as u32 as usize, result)?;
        e.return_to_caller(child, value)?;
        Ok(JIT_STATUS_OK)
    })
}

/// The physical caller owns the call PC, even in a retained body.
/// An unframed child always executes in the adopted image.
pub(super) fn private_trap(
    e: &mut Execution<'_>,
    site: JitTrapOrigin,
    word: usize,
) -> Result<FaultOrigin, Fault> {
    let caller = *e.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
    let body = BodyIndex::new(site.body);
    let (pc, call) = e
        .frame_lease(caller)
        .body(caller.body)
        .and_then(|from| from.checked_instruction(site.caller_pc as usize))
        .ok_or(Fault::InvalidEntry)?;
    let valid_call = call.opcode() == Opcode::CallDirect
        || (caller.image == 0 && call.opcode() == Opcode::CallClosure);
    if !valid_call
        || e.image
            .code
            .body(body)
            .and_then(|f| f.checked_instruction(word))
            .is_none()
    {
        return Err(Fault::InvalidEntry);
    }
    e.scratch.frames.last_mut().expect("published caller").pc = pc;
    Ok(FaultOrigin::PrivateScalar {
        body,
        word: word as u32,
    })
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::word::{Opcode, Operands, encode};
    use kagari_exec::abi::native_call::JIT_STATUS_ENGINE_FAULT;

    use super::{JitTrapOrigin, ScalarTrap, ScalarWindow, finish, publish_scalars};
    use crate::{
        code::{
            StagedProgram,
            tests::{calling_product, i32_constant, verify, wire_draft},
        },
        vm::{
            Fault, RuntimeLimits, Vm,
            jit::{Invocation, Stopped},
        },
    };

    #[test]
    fn private_trap_uses_the_renumbered_body_and_keeps_the_caller_live() {
        let cancel = CancellationToken::default();
        let first = calling_product(i32_constant(0), false);
        let first = StagedProgram::link(verify(first), &cancel).unwrap();
        // The helper moves from body 1 to 0, retaining slot 1. Its trap
        // follows two wide instructions and is beyond the caller's end.
        let mut next = calling_product(i32_constant(1), true);
        let helper = next.functions[0].identity.clone();
        next.functions[0].words[4] = encode(Opcode::Trap, Operands::None).unwrap().as_words()[0];
        let next = first
            .prepare_successor(&cancel, |_| Ok(wire_draft(next)))
            .unwrap();
        assert_eq!(next.function_ref(&helper).unwrap().index(), 1);
        let entry = next.image.entry().unwrap();
        let mut vm = Vm::dedicated(next.image, RuntimeLimits::default());
        vm.with_execution([0, 1], &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            let caller = execution.scratch.frames[0];
            let mut state = Invocation {
                image: None,
                banks: execution.jit_banks(),
                execution,
                stopped: None,
            };
            let control = (ScalarTrap::Trap.status(4).unwrap() as u64) << 32;
            let site = JitTrapOrigin::encode(0, 0).unwrap();
            // SAFETY: the exact active caller is published and the helper
            // traps at its verified word without borrowing any storage.
            let status = unsafe { finish(ptr::from_mut(&mut state).cast(), control, site) };
            assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
            let Some(Stopped::Fault(Fault::Trap, origin)) = state.stopped else {
                panic!("expected the private child's trap");
            };
            let location = execution.location(origin).unwrap();
            assert_eq!(*location.function, helper);
            assert_eq!(
                (location.image_id, location.pc),
                (execution.image.image_id(), 4)
            );
            assert_eq!(execution.scratch.frames, [caller]);
            assert_eq!(execution.scratch.scalars.len(), 1);
        });
    }

    #[test]
    fn publication_moves_overlapping_inputs_before_initializing_gaps() {
        let mut scalars = Vec::with_capacity(46);
        scalars.extend([71, 73]);
        let stage = scalars.as_mut_ptr().wrapping_add(1);
        // The first destination is the second source. Neither the high
        // local inputs nor holes around them are in the visible prefix.
        let inputs = [37, 39].map(|base| ScalarWindow { base, count: 1 });
        // SAFETY: both initialized inputs fit at origins 1 and 3.
        unsafe {
            stage.add(37).write(101);
            stage.add(39).write(103);
            publish_scalars(&mut scalars, stage, inputs, 3, 46);
        }
        assert_eq!(&scalars[..2], [71, 73]);
        assert_eq!(&scalars[2..40], [0; 38]);
        assert_eq!(&scalars[40..], [101, 0, 103, 0, 0, 0]);

        // A single consuming window can also overlap itself and shrink
        // the visible bank. The original caller's locals stay untouched.
        scalars[1..5].copy_from_slice(&[11, 13, 17, 19]);
        let stage = scalars.as_mut_ptr().wrapping_add(1);
        let inputs = [ScalarWindow::default(), ScalarWindow { base: 0, count: 4 }];
        // SAFETY: all four input words are initialized and admitted.
        unsafe { publish_scalars(&mut scalars, stage, inputs, 3, 7) };
        assert_eq!(scalars, [71, 11, 13, 11, 13, 17, 19]);
    }
}
