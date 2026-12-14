//! Materialize a pending same-image chain before its first Runtime
//! operation. No shadow address may survive this synchronous handoff.
use super::{Invocation, Stopped, scalar_trap};
use crate::{
    heap::GcSlot,
    vm::{Execution, Fault, ReturnTo, call::CallHandoff},
};
use kagari_bytecode::word::{Opcode, ResultSlot};
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    ids::FunctionRef,
    jit::{DirectCall, JitLink, ScalarTrap},
};
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

/// Resolve a current generated closure only. This leaf neither
/// publishes nor reenters and never exposes the weak table to code.
pub(super) unsafe extern "C" fn resolve(runtime: *mut c_void, receiver: usize) -> usize {
    // SAFETY: the running body owns this invocation, and the verified
    // operand names a live local in its current (possibly shadow) bank.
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

/// Materialize every parked caller before collecting or growing either bank.
///
/// # Safety
/// Each link and both initialized windows belong to a live suspended
/// native caller. Links are distinct and form a finite singly linked list.
/// Scratch has already admitted the entire chain and cannot move here.
pub(super) unsafe fn publish(mut head: *mut JitLink, e: &mut Execution<'_>) -> Result<(), Fault> {
    // Consume the links once. Reverse them in place so the oldest call
    // enters first, without allocating or recursing on the Rust stack.
    let mut oldest = ptr::null_mut();
    // SAFETY: the sole consumer holds the native callers suspended.
    while let Some(link) = unsafe { head.as_mut() } {
        let previous = link.previous;
        link.previous = oldest;
        oldest = head;
        head = previous;
    }
    // SAFETY: links and windows survive the entire publication.
    while let Some(link) = unsafe { oldest.as_ref() } {
        oldest = link.previous;
        e.advance(link.pc);
        let caller = *e.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        let owner = &e.image.code;
        let from = owner.body(caller.body).ok_or(Fault::InvalidEntry)?;
        let op = from.instruction(link.pc);
        if caller.image != 0 {
            return Err(Fault::InvalidEntry);
        }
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
                let slot = e.scratch.refs[caller.ref_base as usize + op.a() as usize];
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
        let frame = handoff
            .try_enter_direct(e.scratch, index, body, result, e.limits)
            .ok_or(Fault::InvalidEntry)?;
        // SAFETY: only a previously admitted direct call can reach this
        // point. The checked windows are in bounds. Publication finishes
        // before the effect can allocate, reenter or inspect the roots.
        unsafe {
            ptr::copy_nonoverlapping(
                link.roots.cast(),
                e.scratch.refs.as_mut_ptr().add(frame.ref_base as usize),
                refs,
            );
            ptr::copy_nonoverlapping(
                link.scalars,
                e.scratch
                    .scalars
                    .as_mut_ptr()
                    .add(frame.scalar_base as usize),
                scalars,
            );
        }
    }
    Ok(())
}

/// Complete a previously materialized child or record an exact trap.
///
/// # Safety
/// The caller passes its active invocation with either a live pending
/// shadow or a published child frame, and valid scalar storage on success.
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
