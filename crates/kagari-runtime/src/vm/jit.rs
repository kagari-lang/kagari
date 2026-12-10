//! Enter a call-free native body after shared Compact frame admission.
use std::{
    any::Any,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
    sync::Arc,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::{JIT_STATUS_ENGINE_FAULT, JIT_STATUS_INVALID_RUNTIME, JIT_STATUS_OK},
    jit::{JitVmCtx, PollSite, ScalarTrap},
};
use kagari_types::{
    arithmetic::ArithmeticError,
    scalar::{BuiltinType, error::ScalarError},
    ty::TyKind,
};
#[cfg(all(not(target_family = "wasm"), not(miri)))]
use stacker::remaining_stack as probe_remaining_stack;

use crate::heap::{GcHeap, GcSlot};

use super::{Execution, Fault, FaultOrigin, Returned, poll_heap, valid_scalar};

// The bounded generated frame does not include the Rust poll/GC call chain.
const POLL_STACK_MARGIN: usize = 128 * 1024;

impl Execution<'_> {
    pub(super) fn try_run_jit(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
    ) -> Result<Option<Returned>, Fault> {
        let frame = *self.scratch.frames.last().expect("admitted frame");
        let lease = self.frame_lease(frame);
        let Some(native) = lease.jit_entry(frame.body) else {
            return Ok(None);
        };
        let body = lease.body(frame.body).expect("admitted native body");
        // Only run a freshly admitted boundary body. In-VM calls and
        // resumed interpreter frames have no direct JIT transition yet.
        if self.scratch.frames.len() != floor + 1 || frame.pc != body.entry_pc {
            return Ok(None);
        }
        check_stack(native.stack_bytes(), remaining_stack())?;
        let lease = Arc::clone(lease);
        let native = lease.jit_entry(frame.body).expect("selected native entry");
        let body = lease.body(frame.body).expect("selected native body");
        let base = frame.scalar_base as usize;
        let args = self.scratch.scalars[base..base + body.scalar_param_count].as_ptr();
        let mut poll = PollState {
            heap: self.heap,
            roots: &self.scratch.refs,
            cancel: self.cancel,
            failure: None,
        };
        let mut context = JitVmCtx::new(ptr::from_mut(&mut poll).cast(), native_poll);
        let mut result = 0;
        let entries = self
            .jit_entries
            .as_deref_mut()
            .expect("synchronous native activation");
        *entries = entries.saturating_add(1);
        // SAFETY: this exact lease owns the admitted body and code. Its typed
        // scalar prefix is readable and disjoint from the context, poll roots,
        // and result. The backend never retains pointers or unwinds through it.
        let status = unsafe { native.invoke(&mut context, args, &mut result) };
        if let Some((site, failure)) = poll.failure {
            match site {
                PollSite::Instruction(pc) => self.advance(pc),
                PollSite::ForLoopBackEdge(pc) => {
                    self.advance(pc);
                    *fault_origin = FaultOrigin::ForLoopBackEdge;
                }
            }
            return match failure {
                Stopped::Fault(fault) => Err(fault),
                Stopped::Panic(payload) => resume_unwind(payload),
            };
        }
        if let Some((trap, pc)) = ScalarTrap::from_status(status) {
            self.advance(pc);
            return Err(scalar_trap(trap));
        }
        let ty = &body.signature.result;
        if status != JIT_STATUS_OK || !valid_scalar(ty, result) {
            return Err(Fault::InvalidEntry);
        }
        Ok(Some(
            if matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit)) {
                Returned::Unit
            } else {
                Returned::Scalar(result)
            },
        ))
    }
}

fn scalar_trap(trap: ScalarTrap) -> Fault {
    match trap {
        ScalarTrap::Overflow => Fault::Overflow,
        ScalarTrap::DivideByZero => {
            Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))
        }
        ScalarTrap::RemainderByZero => {
            Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::RemainderByZero))
        }
        ScalarTrap::ShiftOutOfRange => Fault::Numeric(ScalarError::ShiftOutOfRange),
        ScalarTrap::Trap => Fault::Trap,
    }
}

fn remaining_stack() -> Option<usize> {
    #[cfg(all(not(target_family = "wasm"), not(miri)))]
    return probe_remaining_stack();

    #[cfg(any(target_family = "wasm", miri))]
    None
}

fn check_stack(frame: usize, remaining: Option<usize>) -> Result<(), Fault> {
    let required = frame
        .checked_add(POLL_STACK_MARGIN)
        .ok_or(Fault::NativeStackOverflow)?;
    if remaining.is_some_and(|bytes| bytes >= required) {
        Ok(())
    } else {
        Err(Fault::NativeStackOverflow)
    }
}

struct PollState<'a> {
    heap: &'a mut GcHeap,
    roots: &'a [GcSlot],
    cancel: &'a CancellationToken,
    failure: Option<(PollSite, Stopped)>,
}

enum Stopped {
    Fault(Fault),
    Panic(Box<dyn Any + Send>),
}

unsafe extern "C" fn native_poll(runtime: *mut c_void, raw_site: usize) -> i32 {
    let Some(site) = PollSite::decode(raw_site) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    // SAFETY: trusted generated code passes its own synchronous invocation
    // context back without aliasing or retaining the pointer.
    let poll = unsafe { &mut *runtime.cast::<PollState<'_>>() };
    if poll.failure.is_some() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the admitted scalar body owns no new GC edges. All other
        // live roots remain in the immutable banks and heap-owned root lists.
        unsafe { poll_heap(poll.heap, poll.roots, poll.cancel, 0) }
    }));
    let failure = match outcome {
        Ok(Ok(())) => return JIT_STATUS_OK,
        Ok(Err(fault)) => Stopped::Fault(fault),
        Err(payload) => Stopped::Panic(payload),
    };
    poll.failure = Some((site, failure));
    JIT_STATUS_ENGINE_FAULT
}

#[cfg(test)]
mod tests {
    use super::{Fault, POLL_STACK_MARGIN, check_stack};

    #[test]
    fn machine_stack_admission_requires_a_known_complete_bound() {
        assert!(matches!(
            check_stack(0, None),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(matches!(
            check_stack(1, Some(POLL_STACK_MARGIN)),
            Err(Fault::NativeStackOverflow)
        ));
        assert!(check_stack(1, Some(POLL_STACK_MARGIN + 1)).is_ok());
    }
}
