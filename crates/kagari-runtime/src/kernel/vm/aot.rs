//! Explicit invocation of an admitted scalar AOT body; no interpreter route.
use super::{EntryArguments, Execution, ExecutionError, Fault, FaultOrigin, Vm, poll_heap};
use crate::kernel::{
    code::BodyIndex,
    heap::{GcHeap, GcSlot},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        compact_native_call::overflow_word_pc,
        native::ExecutableEntryPoint,
        native_call::{
            JIT_STATUS_CANCELLED, JIT_STATUS_ENGINE_FAULT, JIT_STATUS_INVALID_RUNTIME,
            JIT_STATUS_OK, JIT_VALUE_TAG_BOOL, JIT_VALUE_TAG_I32, JIT_VALUE_TAG_UNIT,
            JitCompiledFunction, JitValue, NativeHelperTable, NativeInvocationContext,
        },
    },
    native::{ExecutableFunctionArtifact, ExecutableSafepoint},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    any::Any,
    ffi::c_void,
    mem,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
};

impl Vm {
    pub(in crate::kernel) fn has_native_entry(&self) -> bool {
        self.active.code.mounted_aot().is_some()
    }

    /// Run the active generation's single mounted entry. No named-slot lookup
    /// or interpreter retry is available on this route.
    pub(in crate::kernel) fn run_aot(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(Ty, JitValue), ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        let lease = &self.active.code;
        let index = lease.mounted_aot().ok_or(Fault::AotUnavailable)?.body();
        let body = lease.body(index).ok_or(Fault::InvalidEntry)?;
        let ty = body.signature.result.clone();
        self.with_execution([body.total_refs, body.total_scalars], cancel, |execution| {
            execution.run_aot(index)
        })
        .map(|value| (ty, value))
    }
}

impl Execution<'_> {
    fn run_aot(&mut self, index: BodyIndex) -> Result<JitValue, ExecutionError> {
        let lease = &self.image.code;
        let native = lease
            .mounted_aot()
            .ok_or(Fault::AotUnavailable)?
            .resolve(lease, index)
            .map_err(|_| Fault::InvalidEntry)?;
        let ExecutableEntryPoint::Native { address, .. } = native.artifact.code.entry else {
            return Err(Fault::InvalidEntry.into());
        };
        let body = lease.body(index).ok_or(Fault::InvalidEntry)?;
        self.enter_body(index, None, None, EntryArguments::Ingress(&[]))?;
        let mut poll = PollState {
            heap: self.heap,
            roots: &self.scratch.refs,
            cancel: self.cancel,
            pending: &native.artifact.safepoints,
            stopped: None,
        };
        let context = NativeInvocationContext {
            runtime: ptr::from_mut(&mut poll).cast(),
            helpers: &HELPERS,
        };
        let mut result = JitValue {
            tag: u8::MAX,
            ..JitValue::unit()
        };
        // SAFETY: exact mount admission vouches for the live function and
        // its physical ABI. The selected lease keeps its owner alive. The
        // context, rooted banks and result are disjoint and live for this call.
        let status =
            unsafe { mem::transmute::<usize, JitCompiledFunction>(address)(&context, &mut result) };
        poll.finish(status, result, &native.artifact, &body.signature.result)
            .map_err(|failure| {
                let location = failure.pc.and_then(|pc| {
                    self.advance(pc);
                    self.location(FaultOrigin::Instruction)
                });
                ExecutionError {
                    fault: failure.fault,
                    location,
                }
            })
    }
}

static HELPERS: NativeHelperTable = NativeHelperTable {
    poll_execution: native_poll,
};

struct PollState<'a> {
    heap: &'a mut GcHeap,
    roots: &'a [GcSlot],
    cancel: &'a CancellationToken,
    pending: &'a [ExecutableSafepoint],
    stopped: Option<Stopped>,
}

struct Failure {
    fault: Fault,
    pc: Option<usize>,
}

impl Failure {
    fn protocol(reason: &'static str) -> Self {
        Self {
            fault: Fault::AotProtocol(reason),
            pc: None,
        }
    }
}

enum Stopped {
    Fault(Failure),
    Panic(Box<dyn Any + Send>),
}

impl Stopped {
    fn status(&self) -> i32 {
        if matches!(
            self,
            Self::Fault(Failure {
                fault: Fault::Cancelled,
                ..
            })
        ) {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }
}

impl PollState<'_> {
    fn poll(&mut self, raw_pc: u64) -> i32 {
        if let Some(stopped) = &self.stopped {
            return stopped.status();
        }
        let stopping = self.check_poll(raw_pc);
        let status = stopping.as_ref().map_or(JIT_STATUS_OK, Stopped::status);
        self.stopped = stopping;
        status
    }

    fn check_poll(&mut self, raw_pc: u64) -> Option<Stopped> {
        let Some((point, rest)) = self
            .pending
            .split_first()
            .filter(|(point, _)| point.instruction_offset as u64 == raw_pc)
        else {
            return Some(Stopped::Fault(Failure::protocol("unexpected poll word PC")));
        };
        self.pending = rest;
        // GC can reach host tracing code. Propagate an unwinding panic only
        // after the generated C entry has returned to Rust.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the exclusive execution frame supplies all live bank
            // roots. Parked tasks, statics and host roots are registered.
            unsafe { poll_heap(self.heap, self.roots, self.cancel, 0) }
        }));
        match outcome {
            Ok(Ok(())) => None,
            Ok(Err(fault)) => Some(Stopped::Fault(Failure {
                fault,
                pc: Some(point.instruction_offset),
            })),
            Err(panic) => Some(Stopped::Panic(panic)),
        }
    }

    fn finish(
        self,
        status: i32,
        result: JitValue,
        artifact: &ExecutableFunctionArtifact,
        ty: &Ty,
    ) -> Result<JitValue, Failure> {
        if let Some(stopped) = self.stopped {
            let expected = stopped.status();
            return match stopped {
                Stopped::Panic(payload) => resume_unwind(payload),
                Stopped::Fault(error) if expected == status => Err(error),
                Stopped::Fault(_) => {
                    Err(Failure::protocol("entry did not propagate helper status"))
                }
            };
        }
        if let Some(pc) = overflow_word_pc(status) {
            // A checked overflow bypasses its own poll and may not be mapped
            // to the previous poll. Require the exact next admitted trap site.
            if self
                .pending
                .first()
                .is_some_and(|point| point.instruction_offset == pc)
                && artifact
                    .code
                    .traps
                    .binary_search_by_key(&pc, |point| point.instruction_offset)
                    .is_ok()
            {
                return Err(Failure {
                    fault: Fault::Overflow,
                    pc: Some(pc),
                });
            }
            return Err(Failure::protocol(
                "overflow status does not name the next admitted trap",
            ));
        }
        if status != JIT_STATUS_OK {
            return Err(Failure::protocol("entry returned an unexpected status"));
        }
        if !self.pending.is_empty() {
            return Err(Failure::protocol("entry returned before its final poll"));
        }
        if !valid_result(ty, result) {
            return Err(Failure::protocol("entry returned an invalid scalar result"));
        }
        Ok(result)
    }
}

unsafe extern "C" fn native_poll(state: *const c_void, pc: u64) -> i32 {
    // SAFETY: trusted code passes back this invocation's live context pointer
    // only during the synchronous call, with no concurrent helper use.
    let Some(state) = (unsafe { state.cast_mut().cast::<PollState<'_>>().as_mut() }) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    state.poll(pc)
}

fn valid_result(ty: &Ty, result: JitValue) -> bool {
    match (ty.kind(), result.tag) {
        (TyKind::Builtin(BuiltinType::Unit), JIT_VALUE_TAG_UNIT) => result.payload == 0,
        (TyKind::Builtin(BuiltinType::Bool), JIT_VALUE_TAG_BOOL) => matches!(result.payload, 0 | 1),
        (TyKind::Builtin(BuiltinType::I32), JIT_VALUE_TAG_I32) => {
            i32::try_from(result.payload).is_ok()
        }
        _ => false,
    }
}
