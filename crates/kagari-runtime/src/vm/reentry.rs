//! A synchronous Native callback owns only the suffix it adds to Scratch.

use std::sync::Arc;

#[cfg(all(not(target_family = "wasm"), not(miri)))]
use stacker::remaining_stack;

use kagari_exec::ids::FunctionRef;

use crate::{
    code::{BodyIndex, ClosureTarget, CodeLease, NamedEntry},
    heap::{GcError, GcSlot, callables::Callable},
    native::binding::NativeFault,
};

use super::{
    Argument, EntryArguments, Execution, ExecutionError, Fault, FaultOrigin, Returned, RunOutcome,
    Value,
    statics::{abandoned_initializer, initializer_failure},
};

const MAX_REENTRY_DEPTH: u8 = 32;

pub(super) enum ScopedReturn {
    Unit,
    Scalar(u64),
    /// The reference is already in the caller's pre-reserved result slot.
    Ref,
}

impl Execution<'_> {
    /// Reenter through an exported typed handle resolved against this
    /// activation's image. Publication is adopted at the next outer entry.
    pub(super) fn reenter_export(
        &mut self,
        entry: &NamedEntry,
        arguments: &[Argument<'_>],
    ) -> Result<Value, NativeFault> {
        self.check_reentry_failure()?;
        let slot = self.image.resolve_named(entry).ok_or(Fault::InvalidEntry)?;
        let result = self.reenter_named(slot, EntryArguments::Ingress(arguments));
        self.check_reentry_failure()?;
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
    #[cfg(test)]
    pub(super) unsafe fn reenter(
        &mut self,
        receiver: GcSlot,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        // SAFETY: the exact function-typed Native argument is still rooted in
        // the outer outgoing bank. No bank or heap borrow spans the callback.
        let target = match unsafe { self.heap.callable(receiver) }.ok_or(Fault::InvalidCallable)? {
            Callable::Named(slot) => Callable::Named(slot),
            Callable::Generated { lease, body } => Callable::Generated {
                lease: Arc::clone(lease),
                body,
            },
        };
        self.reenter_target(
            target,
            Some(receiver),
            EntryArguments::Ingress(arguments),
            Self::run_from,
        )
    }

    pub(super) fn reenter_named(
        &mut self,
        slot: FunctionRef,
        arguments: EntryArguments<'_>,
    ) -> Result<Value, ExecutionError> {
        self.reenter_selected(ClosureTarget::Named(slot), arguments, Self::run_from)
    }

    pub(super) fn reenter_exact(
        &mut self,
        body: BodyIndex,
        arguments: EntryArguments<'_>,
    ) -> Result<Value, ExecutionError> {
        self.reenter_selected(ClosureTarget::Exact(body), arguments, Self::run_from)
    }

    /// Run a selected script callback, publishing a reference result into an
    /// existing slot in the caller's temporary-root scope. Scalar, unit and
    /// fault exits leave that slot unchanged.
    pub(super) fn reenter_scoped(
        &mut self,
        target: ClosureTarget,
        arguments: EntryArguments<'_>,
        result_slot: usize,
    ) -> Result<ScopedReturn, ExecutionError> {
        assert!(
            result_slot < self.heap.scoped_base(),
            "reserved callback result slot"
        );
        self.reenter_selected(target, arguments, |execution, floor, origin| {
            match execution.drive_until_boundary(floor, origin, &mut None, None)? {
                RunOutcome::Complete(Returned::Ref(slot)) => {
                    if slot.is_null() {
                        return Err(GcError::InvalidSlot.into());
                    }
                    // SAFETY: the return bank is live, the active lineage leases
                    // any literal, and nested scopes preserve the caller's prefix.
                    unsafe { execution.heap.scoped_set(result_slot, slot) };
                    Ok(ScopedReturn::Ref)
                }
                RunOutcome::Complete(Returned::Scalar(bits)) => Ok(ScopedReturn::Scalar(bits)),
                RunOutcome::Complete(Returned::Unit) => Ok(ScopedReturn::Unit),
                RunOutcome::Waiting(_) | RunOutcome::Yielded => Err(Fault::SuspensionUnavailable),
            }
        })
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

    fn reenter_selected<R>(
        &mut self,
        target: ClosureTarget,
        arguments: EntryArguments<'_>,
        run: impl FnOnce(&mut Self, usize, &mut FaultOrigin) -> Result<R, Fault>,
    ) -> Result<R, ExecutionError> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        let target = match target {
            ClosureTarget::Named(slot) => Callable::Named(slot),
            ClosureTarget::Exact(body) => Callable::Generated {
                lease: Arc::clone(&self.image.code),
                body,
            },
        };
        self.reenter_target(target, None, arguments, run)
    }

    fn reenter_target<R>(
        &mut self,
        target: Callable<Arc<CodeLease>>,
        receiver: Option<GcSlot>,
        arguments: EntryArguments<'_>,
        run: impl FnOnce(&mut Self, usize, &mut FaultOrigin) -> Result<R, Fault>,
    ) -> Result<R, ExecutionError> {
        let mut suffix = Reentry::new(self)?;
        let execution = &mut suffix.execution;
        let mut origin = FaultOrigin::Instruction;
        let result = match target {
            Callable::Named(slot) => {
                let index = execution
                    .image
                    .body_index(slot)
                    .ok_or(Fault::InvalidCallable)?;
                execution.enter_body(index, None, None, arguments)
            }
            Callable::Generated { lease, body } => {
                if lease.lineage_id() != execution.image.code.lineage_id() {
                    return Err(Fault::InvalidCallable.into());
                }
                let retained = (lease.image_id() != execution.image.image_id()).then_some(lease);
                execution.enter_body(body, retained, receiver, arguments)
            }
        }
        .and_then(|()| run(execution, suffix.frames, &mut origin));
        result.map_err(|fault| {
            let location = (execution.scratch.frames.len() > suffix.frames)
                .then(|| execution.location(origin))
                .flatten();
            let error = ExecutionError::at(fault, location);
            execution.fail_initializers_from(suffix.frames, || {
                initializer_failure(&error.fault, error.location.clone())
            });
            error
        })
    }
}

fn terminal(mut fault: &Fault) -> bool {
    loop {
        fault = match fault {
            Fault::NativeCallback(error) => &error.fault,
            Fault::TaskDependency(error) => &error.original.fault,
            Fault::PairBranch(error) => &error.fault,
            Fault::DtoMember { cause, .. } => cause,
            _ => break,
        };
    }
    matches!(
        fault,
        Fault::Cancelled
            | Fault::StackOverflow
            | Fault::NativeStackOverflow
            | Fault::AllocationFailure
            | Fault::ArrayTooLong
            | Fault::StringTooLong
            | Fault::StringFormatLimit
            | Fault::DtoStringLimit
            | Fault::Heap(
                GcError::AllocationFailure
                    | GcError::LimitExceeded
                    | GcError::NativeFinalizerPanicked
            )
    )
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
}

impl<'run, 'vm> Reentry<'run, 'vm> {
    fn new(execution: &'run mut Execution<'vm>) -> Result<Self, Fault> {
        let scratch = &mut execution.scratch;
        // The VM frame budget does not account for recursively entered Rust
        // stack frames. The depth ceiling also applies on Wasm and Miri.
        if scratch.reentry_depth >= MAX_REENTRY_DEPTH || !has_rust_stack() {
            return Err(Fault::NativeStackOverflow);
        }
        scratch.reentry_depth += 1;
        Ok(Self {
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
        self.execution
            .fail_initializers_from(self.frames, abandoned_initializer);
        let scratch = &mut self.execution.scratch;
        scratch.frames.truncate(self.frames);
        scratch.refs.truncate(self.refs);
        scratch.scalars.truncate(self.scalars);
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
