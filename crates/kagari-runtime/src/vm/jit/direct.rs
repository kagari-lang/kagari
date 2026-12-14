//! Materialize a pending same-image chain before its first Runtime
//! operation. Roots stay in place. Only the innermost scalar stage is live.
use super::{Invocation, Stopped, scalar_trap};
use crate::{
    heap::GcSlot,
    vm::{CallFrame, Execution, Fault, ReturnTo, call::CallHandoff},
};
use kagari_bytecode::word::{Opcode, ResultSlot};
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    ids::FunctionRef,
    jit::{DirectCall, ScalarTrap},
};
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

/// Resolve a current generated closure only. This leaf neither
/// publishes nor reenters and never exposes the weak table to code.
pub(super) unsafe extern "C" fn resolve(runtime: *mut c_void, receiver: usize) -> usize {
    // SAFETY: the running body owns this invocation, and the verified
    // operand names a live local in its current Scratch window.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let slot = unsafe { state.banks.roots.cast::<GcSlot>().add(receiver).read() };
    let found = catch_unwind(AssertUnwindSafe(|| {
        let e = &state.execution;
        e.heap.generated_target(slot, e.image.image_id())
    }));
    match found {
        Ok(Some(target)) => target.index() as usize,
        Ok(None) => usize::MAX,
        Err(panic) => {
            state.stopped = Some(Stopped::Panic(panic));
            usize::MAX
        }
    }
}

const _: () = assert!(align_of::<CallFrame>() >= align_of::<u32>());

/// Materialize parked calls before collecting or growing either bank.
///
/// # Safety
/// The admitted PCs occupy the high end of spare frame storage, one per
/// call in entry order. Every child initialized its complete root window.
/// The current effect or call has staged its scalar operands. No bank
/// or frame allocation may move until commit.
pub(super) unsafe fn publish(
    sites: *const u32,
    count: usize,
    staged: &[u64; DirectCall::BANK_LIMIT],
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
                    e.heap.generated_target(slot, e.image.image_id()),
                    [op.b(), op.c()],
                    op.extension().closure_result(),
                )
            }
            _ => return Err(Fault::InvalidEntry),
        };
        let index = index.ok_or(Fault::InvalidEntry)?;
        let result = result.ok_or(Fault::InvalidEntry)?;
        let body = owner.body(index).ok_or(Fault::InvalidEntry)?;
        let [refs, scalars] = body.bank_extents;
        if refs > DirectCall::BANK_LIMIT || scalars > DirectCall::BANK_LIMIT {
            return Err(Fault::InvalidEntry);
        }
        let handoff = CallHandoff::new(from, caller, bases);
        let (frame, next, skipped) = handoff
            .direct_frame(scratch, index, body, result, e.limits)
            .ok_or(Fault::InvalidEntry)?;
        // Only skipped parent roots are dead. A child tail may already
        // contain its running descendant's inputs.
        for slot in skipped {
            // SAFETY: admission bounds the base and all preceding slots.
            unsafe { scratch.refs.as_mut_ptr().add(slot).write(GcSlot::NULL) };
        }
        // SAFETY: this pointer starts at the existing top. Depth admission
        // reserves count additional frames without any reallocation.
        unsafe { slots.add(i).write(caller) };
        caller = frame;
        ends = next;
    }
    // The parents resume from SSA. A call consumes their entire outgoing
    // windows, including any slots outside the selected argument range.
    // Preserve the deepest full stage across non-consuming effects.
    let base = caller.scalar_base as usize;
    scratch.set_scalar_end(base);
    scratch.scalars.extend_from_slice(&staged[..ends[1] - base]);
    // SAFETY: each root window starts within the previous initialized
    // extent. No intermediate shrink may discard a wider descendant.
    unsafe {
        slots.add(count).write(caller);
        scratch.frames.set_len(depth + count);
        scratch.refs.set_len(ends[0]);
    }
    e.publish_guards(depth);
    Ok(())
}

/// Complete a previously materialized child or record an exact trap.
///
/// # Safety
/// The caller passes its active invocation with either a live pending
/// call or a published child frame, and valid scalar storage on success.
pub(super) unsafe extern "C" fn finish(
    runtime: *mut c_void,
    status: i32,
    pc: usize,
    out: *mut u64,
) -> i32 {
    // SAFETY: generated code releases the invocation for this callback.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    state.helper(|e, _| {
        if let Some((trap, word)) = ScalarTrap::from_status(status) {
            e.advance(word);
            return Err(scalar_trap(trap));
        }
        if status != JIT_STATUS_OK {
            return Err(Fault::InvalidEntry);
        }
        let child = *e.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        let body = e.image.code.body(child.body).ok_or(Fault::InvalidEntry)?;
        let result = if matches!(child.destination(), ReturnTo::Caller(ResultSlot::Scalar(_))) {
            // SAFETY: the selected entry wrote its result on success.
            unsafe { out.read() }
        } else {
            0
        };
        let value = e.return_from_jit(body, pc, result)?;
        e.return_to_caller(child, value)?;
        Ok(JIT_STATUS_OK)
    })
}
