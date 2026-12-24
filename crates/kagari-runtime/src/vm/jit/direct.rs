//! Materialize a pending same-image chain before its first Runtime
//! operation. Roots stay in place. Only the innermost scalar stage is live.
use super::Invocation;
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use crate::{
    heap::GcSlot,
    vm::{
        CallFrame, Execution, Fault,
        call::{CallHandoff, Reply},
        roots::RootSite,
        scratch::ScalarBank,
    },
};
use kagari_bytecode::{verify::groups::Action, word::Opcode};
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    ids::FunctionRef,
    jit::{JitTrap, ScalarWindow},
};
use std::{ffi::c_void, ptr, slice};

const _: () = assert!(align_of::<CallFrame>() >= align_of::<u32>());

/// Materialize parked calls before collecting or growing either bank.
///
/// # Safety
/// The admitted private chain belongs to the adopted image. One PC per
/// call occupies the high end of spare frame storage in entry order.
/// All child root locals and the youngest outgoing window are initialized.
/// Clear skipped ancestor suffixes before growing root lengths. At the
/// published frame's outgoing base `staged`, the executing instruction
/// initialized exactly the nonempty `inputs`. They are sorted, disjoint and
/// in bounds for the youngest frame. No allocation may move until commit.
pub(super) unsafe fn publish(
    sites: *const u32,
    count: usize,
    staged: *const u64,
    inputs: [ScalarWindow; 2],
    e: &mut Execution<'_>,
) -> Result<(), Fault> {
    let scratch = &mut *e.scratch;
    let depth = scratch.frames.len();
    let mut caller = *scratch.frames.last().ok_or(Fault::InvalidEntry)?;
    let mut ends = [scratch.refs.len(), scratch.scalars.len()];
    if count == 0 || caller.image != 0 || !scratch.fits_active(ends, count) {
        return Err(Fault::InvalidEntry);
    }
    let slots = scratch.frames.as_mut_ptr().wrapping_add(depth - 1);
    let owner = &e.image.code;
    // Publication cannot adopt another image. Each resolved child is
    // also the caller for the next PC in this chain.
    let mut from = owner.body(caller.body).ok_or(Fault::InvalidEntry)?;
    for i in 0..count {
        // SAFETY: the top frame is already live. Each additional frame
        // written at the low end leaves at least one word at the high
        // end per remaining spare slot, preserving all unread PCs.
        let pc = unsafe { sites.add(i).read() };
        caller.publish(from.exec_pc(pc as usize), RootSite::Suspended);
        let (op, site) = from.native_site(caller.pc);
        let (target, bases, result) = match op.opcode() {
            Opcode::CallDirect => {
                let target = FunctionRef::new(op.script_target() as usize);
                (
                    owner.direct_target(target),
                    [
                        op.a(),
                        match site {
                            Some(Action::Call {
                                base: Some(base), ..
                            }) => u32::from(base),
                            _ => op.b(),
                        },
                    ],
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
                    unsafe { e.heap.generated_target(slot, e.image.image_id()) }.and_then(
                        |(local, unit)| {
                            let body = unit.body(local)?;
                            Some((body.native_index?, body))
                        },
                    ),
                    [op.b(), op.c()],
                    op.extension().closure_result(),
                )
            }
            _ => return Err(Fault::InvalidEntry),
        };
        let (index, body) = target.ok_or(Fault::InvalidEntry)?;
        let result = result.ok_or(Fault::InvalidEntry)?;
        let handoff = CallHandoff::new(from, caller, bases);
        let (frame, next, skipped) = handoff
            .direct_frame(scratch, index, body, result, true)
            .ok_or(Fault::InvalidEntry)?;
        // A child tail may already contain its running descendant's inputs.
        for slot in skipped {
            // SAFETY: admission bounds the base and all preceding slots.
            unsafe { scratch.refs.as_mut_ptr().add(slot).write(GcSlot::NULL) };
        }
        // SAFETY: this pointer starts at the existing top. Physical admission
        // reserves count additional frames without any reallocation.
        unsafe { slots.add(i).write(caller) };
        from = body;
        caller = frame;
        #[cfg(feature = "jit-dump")]
        caller.mark_private();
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
    scalars: &mut ScalarBank,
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
    scalars.expose(end);
    let added = &mut scalars[len.min(end)..];
    let mut cursor = 0;
    for input in ranges {
        let start = base + usize::from(input.base);
        added[cursor..start.saturating_sub(len)].fill(0);
        cursor = (start + usize::from(input.count)).saturating_sub(len);
    }
    added[cursor..].fill(0);
}

/// Complete a previously materialized child or record an exact trap.
///
/// # Safety
/// The caller passes its active invocation and the exact child control
/// word. A trap without a child frame names the selected adopted body
/// and its caller's word. Only for a successful group, `result` is the
/// address of the initialized payload in the caller's private stack area,
/// readable through this callback. Pending ancestors are ready for publication.
pub(super) unsafe extern "C" fn finish(runtime: *mut c_void, control: u64, result: u64) -> i32 {
    // SAFETY: generated code releases the invocation for this callback.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    #[cfg(feature = "jit-dump")]
    jit_metrics::record(|c| c.finishes += 1);
    state.helper(|e, origin| {
        let status = (control >> 32) as i32;
        if let Some((trap, word)) = JitTrap::from_status(status) {
            return Err(e.native_trap(trap, word, result, origin));
        }
        if status != JIT_STATUS_OK {
            return Err(Fault::InvalidEntry);
        }
        let Some(&child) = e.scratch.frames.last() else {
            return Err(Fault::InvalidEntry);
        };
        if child.image != 0 || e.scratch.frames.len() < 2 {
            return Err(Fault::InvalidEntry);
        }
        let Some(body) = e.image.code.body(child.body) else {
            return Err(Fault::InvalidEntry);
        };
        let words = if let Some(shape) = body.native_result() {
            let address = usize::try_from(result).map_err(|_| Fault::InvalidEntry)?;
            let payload = ptr::with_exposed_provenance::<u64>(address);
            if payload.is_null() || !payload.is_aligned() {
                return Err(Fault::InvalidEntry);
            }
            // SAFETY: the private ABI lends an aligned, disjoint area with
            // every word initialized on success for the materialized child.
            // No callback or collection intervenes before copying the words.
            unsafe { slice::from_raw_parts(payload, shape.width()) }
        } else {
            slice::from_ref(&result)
        };
        let value = e.finish_native_return(body, control as u32 as usize, words)?;
        match value {
            Reply::Value(returned) => {
                e.return_to_caller(child, returned)?;
            }
            Reply::Components(words) => e.finish_components(child, words)?,
        }
        Ok(JIT_STATUS_OK)
    })
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::{
        program::{ConstantOperand, TypedConstant},
        word::{Opcode, Operands, ResultSlot, encode},
    };
    use kagari_exec::{
        abi::{
            native_call::{JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK},
            representation::SlotType,
        },
        jit::{JitCapacity, JitTrapOrigin},
    };
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use super::{JitTrap, ScalarBank, ScalarWindow, finish, publish_scalars};
    use crate::{
        code::tests::{
            calling_product, emit, i32_constant, patch, projection::link_projected, verify,
            wire_draft,
        },
        vm::{
            Fault, RuntimeLimits, Vm,
            jit::{Invocation, Stopped, effect::native_effect, native_call},
        },
    };

    #[test]
    fn a_published_recursive_child_cannot_renew_the_outer_budget() {
        let cancel = CancellationToken::default();
        let mut product = calling_product(i32_constant(7), false);
        product.modules[0].constants.push(TypedConstant {
            ty: BuiltinType::String,
            value: ConstantOperand::Str("published".into()),
        });
        let body = &mut product.functions[0];
        body.refs
            .push(SlotType::Value(Ty::builtin(BuiltinType::String)));
        body.words.clear();
        emit(
            body,
            Opcode::LoadString,
            Operands::Index { reg: 0, index: 1 },
        );
        let helper = body.words.len();
        emit(
            body,
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 0,
                scalar_base: 0,
                result: ResultSlot::Scalar(0),
                target: 1,
            },
        );
        let recurse = body.words.len();
        emit(
            body,
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 0,
                scalar_base: 0,
                result: ResultSlot::Unit,
                target: 0,
            },
        );
        emit(body, Opcode::ReturnUnit, Operands::None);
        let linked = link_projected(verify(product), &cancel).unwrap();
        let entry = linked.image.entry().unwrap();
        let mut vm = Vm::dedicated(linked.image, RuntimeLimits::default());
        vm.with_execution([1, 1], &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            execution
                .scratch
                .reserve_chain([2, 2], 2, 0, execution.limits)
                .unwrap();
            let outer = execution.scratch.frames[0];
            let mut state = Invocation::new(execution.jit_banks(), execution);
            state.outer = Some((1, outer.body, 1));
            // Drive two levels of the same body. The literal publishes the
            // child before its call, leaving both pending counts at zero.
            for depth in [1, 2] {
                if depth == 2 {
                    // SAFETY: capacity for the child was reserved above.
                    unsafe {
                        state.banks.sites.write(recurse as u32);
                        state.banks.roots.add(1).write(ptr::null_mut());
                    }
                    state.banks.pending = 1;
                }
                let mut out = 0;
                // SAFETY: both PCs belong to this frame. The helper takes
                // no arguments and writes one scalar to the local output.
                unsafe {
                    assert_eq!(
                        native_effect(ptr::from_mut(&mut state).cast(), 0),
                        JIT_STATUS_OK
                    );
                    assert_eq!(state.banks.pending, 0);
                    assert!(!state.banks.literal_base.is_null());
                    assert_eq!(
                        native_call(
                            ptr::from_mut(&mut state).cast(),
                            helper,
                            ptr::null(),
                            &mut out
                        ),
                        JIT_STATUS_OK
                    );
                }
                assert_eq!(out, 7);
                assert_eq!(state.execution.scratch.frames.len(), depth);
                let expected = if depth == 1 {
                    state
                        .execution
                        .jit_capacity(outer, state.execution.body(outer), 1)
                } else {
                    JitCapacity::INACTIVE
                };
                assert_eq!(state.banks.renewed_capacity, expected);
            }
        });
    }

    #[test]
    fn private_trap_uses_the_renumbered_body_and_keeps_the_caller_live() {
        let cancel = CancellationToken::default();
        let first = calling_product(i32_constant(0), false);
        let first = link_projected(verify(first), &cancel).unwrap();
        // The helper moves from body 1 to 0, retaining slot 1. Its trap
        // follows two wide instructions and is beyond the caller's end.
        let mut next = calling_product(i32_constant(1), true);
        let helper = next.functions[0].identity.clone();
        next.functions[0].words[4] = encode(Opcode::Trap, Operands::None).unwrap().as_words()[0];
        let draft = patch::bodies(&first, wire_draft(next));
        let next = patch::prepare(&first, &draft, &cancel).unwrap();
        assert_eq!(next.function_ref(&helper).unwrap().index(), 1);
        let entry = next.image.entry().unwrap();
        let mut vm = Vm::dedicated(next.image, RuntimeLimits::default());
        vm.with_execution([0, 1], &cancel, |execution| {
            execution.enter(entry, &[]).unwrap();
            let caller = execution.scratch.frames[0];
            let mut state = Invocation::new(execution.jit_banks(), execution);
            let control = (JitTrap::Trap.status(4).unwrap() as u64) << 32;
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
        let mut scalars = ScalarBank::default();
        scalars.reserve_for_test(46);
        scalars.expose(46);
        scalars.fill(99);
        scalars.expose(2);
        scalars.copy_from_slice(&[71, 73]);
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
        assert_eq!(scalars[..], [71, 11, 13, 11, 13, 17, 19]);
    }
}
