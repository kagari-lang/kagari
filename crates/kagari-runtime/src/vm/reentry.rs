//! A synchronous Native callback owns only the suffix it adds to Scratch.

use std::sync::Arc;

#[cfg(all(not(target_family = "wasm"), not(miri)))]
use stacker::remaining_stack;

use kagari_exec::ids::FunctionRef;

use super::{
    Argument, Execution, ExecutionError, Fault, FaultOrigin, Value,
    closures::{ResolvedClosure, resolve_closure},
    native::guard::GuardFloor,
    statics::{abandoned_initializer, initializer_failure},
};
use crate::{
    code::{BodyIndex, NamedEntry, PreparedFunc, Selection},
    heap::{GcError, GcSlot},
    native::binding::NativeFault,
};

const MAX_REENTRY_DEPTH: u8 = 32;

impl Execution<'_> {
    /// Reenter through an exported typed handle resolved against this
    /// activation's image. Publication is adopted at the next outer entry.
    pub(super) fn reenter_export(
        &mut self,
        entry: &NamedEntry,
        arguments: &[Argument<'_>],
    ) -> Result<Value, NativeFault> {
        self.with_reentry_result(|execution| {
            let slot = execution
                .image
                .resolve_named(entry)
                .ok_or(Fault::InvalidHandle)?;
            execution.reenter_named(slot, arguments)
        })
    }

    /// Arbitrate the entire provider request, including codecs that can themselves
    /// reenter. The first terminal failure wins over a later error or success.
    pub(super) fn with_reentry_result<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T, ExecutionError>,
    ) -> Result<T, NativeFault> {
        self.check_reentry_failure()?;
        let result = run(self);
        if let Some(first) = &mut self.scratch.reentry_failure {
            // A collection adapter records its failure before the enclosing codec
            // can attach a field path and stage. Never accept a different cause.
            if let Err(error) = result
                && error
                    .fault
                    .conversion_callback()
                    .is_some_and(|cause| Arc::ptr_eq(cause, first))
            {
                *first = Arc::new(error);
            }
            return Err(NativeFault::Execution(Arc::clone(first)));
        }
        result.map_err(|error| {
            let error = Arc::new(error);
            if terminal(&error.fault) {
                self.scratch.reentry_failure = Some(Arc::clone(&error));
            }
            NativeFault::Execution(error)
        })
    }

    pub(super) fn check_reentry_failure(&self) -> Result<(), NativeFault> {
        if let Some(error) = &self.scratch.reentry_failure {
            return Err(NativeFault::Execution(Arc::clone(error)));
        }
        Ok(())
    }

    /// # Safety
    /// `receiver` must be a live, function-typed argument rooted below the
    /// nested frame, in this execution's heap and lineage.
    pub(super) unsafe fn reenter(
        &mut self,
        receiver: GcSlot,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.check_cancel()?;
        // SAFETY: the exact function-typed Native argument is still rooted in
        // the outer outgoing bank. No bank or heap borrow spans the callback.
        let resolved = unsafe { resolve_closure(self.image, self.heap, receiver, None, |_| true) }?;
        match resolved {
            ResolvedClosure::Active(index, body) => self.reenter_admitted(
                (index, Some(body)),
                None,
                body.closure_captures.is_some().then_some(receiver),
                arguments,
            ),
            ResolvedClosure::Retained(lease) => self.reenter_admitted(
                (lease.body.local(), None),
                Some(lease.clone()),
                Some(receiver),
                arguments,
            ),
        }
    }

    pub(super) fn reenter_named(
        &mut self,
        slot: FunctionRef,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.check_cancel()?;
        let (index, body) = self
            .image
            .code
            .direct_target(slot)
            .ok_or(Fault::InvalidCallable)?;
        self.reenter_admitted((index, Some(body)), None, None, arguments)
    }

    pub(super) fn reenter_exact(
        &mut self,
        body: BodyIndex,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.check_cancel()?;
        self.reenter_admitted((body, None), None, None, arguments)
    }

    /// Restore the temporary-root stack on normal return, failure, or unwind.
    /// No heap borrow spans `run`. The caller must not use suffix indices or
    /// rely on their roots after this scope ends.
    pub(super) fn with_temp_roots<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        let base = self.heap.scoped_base();
        let scope = TempRoots {
            execution: self,
            base,
        };
        run(scope.execution)
    }

    pub(super) fn with_native_suffix<R>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let suffix = Reentry::new(self)?;
        run(suffix.execution)
    }

    pub(super) fn reenter_admitted(
        &mut self,
        (index, prepared): (BodyIndex, Option<&PreparedFunc>),
        retained: Option<Selection>,
        receiver: Option<GcSlot>,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        let mut suffix = Reentry::new(self)?;
        let execution = &mut suffix.execution;
        let mut origin = FaultOrigin::Instruction;
        let result = execution
            .enter_body(index, prepared, retained, receiver, arguments)
            .and_then(|()| {
                #[cfg(feature = "jit-dump")]
                execution.scratch.frames[suffix.frames].mark_reentry();
                execution.run_from(suffix.frames, &mut origin)
            });
        result.map_err(|fault| {
            #[cfg(feature = "debugger")]
            let interrupted = execution.debug_trap(&fault, suffix.frames);
            let location = (execution.scratch.frames.len() > suffix.frames)
                .then(|| execution.location(origin))
                .flatten();
            let error = ExecutionError::at(fault, location);
            #[cfg(feature = "debugger")]
            if interrupted {
                // A provider can catch ordinary callback faults. Once the stop
                // observes cancellation, neither recovery nor a new Host effect
                // may erase that decision, even without automatic polls.
                execution
                    .scratch
                    .reentry_failure
                    .get_or_insert_with(|| Arc::new(error.clone()));
            }
            execution.fail_initializers_from(suffix.frames, || {
                initializer_failure(&error.fault, error.location.clone())
            });
            error
        })
    }
}

fn terminal(fault: &Fault) -> bool {
    match fault.original() {
        Fault::Cancelled
        | Fault::StackOverflow
        | Fault::NativeStackOverflow
        | Fault::AllocationFailure
        | Fault::ArrayTooLong
        | Fault::StringTooLong
        | Fault::StringFormatLimit
        | Fault::ConversionStringLimit => true,
        Fault::Heap(error) | Fault::Native(NativeFault::Heap(error)) => matches!(
            error,
            GcError::AllocationFailure | GcError::LimitExceeded | GcError::NativeFinalizerPanicked
        ),
        _ => false,
    }
}

struct TempRoots<'run, 'vm> {
    execution: &'run mut Execution<'vm>,
    base: usize,
}

impl Drop for TempRoots<'_, '_> {
    fn drop(&mut self) {
        self.execution.heap.scoped_truncate(self.base);
    }
}

struct Reentry<'run, 'vm> {
    execution: &'run mut Execution<'vm>,
    refs: usize,
    scalars: usize,
    frames: usize,
    images: usize,
    previous_floor: usize,
    previous_guard_floor: GuardFloor,
}

impl<'run, 'vm> Reentry<'run, 'vm> {
    fn new(execution: &'run mut Execution<'vm>) -> Result<Self, Fault> {
        let scratch = &mut execution.scratch;
        // The Scratch byte limit does not account for recursively entered Rust
        // stack frames. The depth ceiling also applies on Wasm and Miri.
        if scratch.reentry_depth >= MAX_REENTRY_DEPTH || !has_rust_stack() {
            return Err(Fault::NativeStackOverflow);
        }
        scratch.reentry_depth += 1;
        let previous_floor = scratch.reentry_floor;
        let previous_guard_floor = scratch.guard_floor;
        scratch.reentry_floor = scratch.frames.len();
        scratch.guard_floor = scratch.guard_mark();
        Ok(Self {
            previous_floor,
            previous_guard_floor,
            refs: scratch.refs.len(),
            scalars: scratch.scalars.len(),
            frames: scratch.frames.len(),
            images: scratch.images.len(),
            execution,
        })
    }
}

impl Drop for Reentry<'_, '_> {
    fn drop(&mut self) {
        // Also handle an unwinding Rust provider. Completed effects survive,
        // but no nested initializer, execution root or code lease stays active.
        self.execution.release_drive_guards();
        self.execution
            .fail_initializers_from(self.frames, abandoned_initializer);
        // A provider can enter another sibling before the caller dispatches again.
        #[cfg(feature = "debugger")]
        if let Some(debugger) = &mut self.execution.debugger {
            debugger.truncate(self.frames);
        }
        let scratch = &mut self.execution.scratch;
        // Each nested machine invocation must unlink before its VM suffix
        // (including retained ingress leases) can be released.
        assert!(
            scratch
                .segments
                .iter()
                .next()
                .is_none_or(|s| s.index < self.frames)
        );
        scratch.guard_floor = self.previous_guard_floor;
        scratch.reentry_floor = self.previous_floor;
        scratch.frames.truncate(self.frames);
        scratch.refs.truncate(self.refs);
        scratch.scalars.expose(self.scalars);
        scratch.images.truncate(self.images);
        scratch.reentry_depth -= 1;
    }
}

fn has_rust_stack() -> bool {
    #[cfg(all(not(target_family = "wasm"), not(miri)))]
    return remaining_stack().is_none_or(|remaining| remaining >= 128 * 1024);

    #[cfg(any(target_family = "wasm", miri))]
    true
}
