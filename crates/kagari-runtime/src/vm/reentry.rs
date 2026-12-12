//! A synchronous Native callback owns only the suffix it adds to Scratch.

use std::sync::Arc;

#[cfg(all(not(target_family = "wasm"), not(miri)))]
use stacker::remaining_stack;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::ids::FunctionRef;
use kagari_types::callable::Signature;

use crate::{
    code::{
        BodyIndex, ClosureTarget, CodeLease, NamedEntry, PreparedFunc, protocol::ScalarProtocol,
    },
    heap::{GcError, GcSlot},
    native::binding::NativeFault,
};

use super::{
    Argument, EntryArguments, Execution, ExecutionError, Fault, FaultOrigin, Limits, Location,
    Returned, RunOutcome, Scratch, Value, check_execution_cancel,
    closures::resolve_closure,
    dispatch::ReturnBoundary,
    hashing::hash_scalar,
    statics::{abandoned_initializer, initializer_failure},
};

const MAX_REENTRY_DEPTH: u8 = 32;

pub(super) enum ScopedReturn {
    Unit,
    Scalar(u64),
    /// The reference is already in the caller's pre-reserved result slot.
    Ref,
}

/// An exact body from the current activation. The proof never travels with
/// a Native binding or a stored collection across publication.
#[derive(Clone, Copy)]
pub(super) struct ScalarEntry<'image> {
    index: BodyIndex,
    body: &'image PreparedFunc,
    operation: ScalarProtocol,
    code: &'image CodeLease,
    cancel: &'image CancellationToken,
}

impl ScalarEntry<'_> {
    pub(super) fn is_predicate(self) -> bool {
        matches!(self.operation, ScalarProtocol::EqI32)
    }

    /// Only Scratch can change during a scalar call. A checked heap read
    /// already excludes quarantine for its entire non-collecting loan.
    pub(super) fn call(
        self,
        scratch: &mut Scratch,
        limits: Limits,
        quarantine: Result<(), GcError>,
        scalars: &[u64],
    ) -> Result<u64, ExecutionError> {
        check_execution_cancel(self.cancel)?;
        Reentry::check(scratch)?;
        quarantine.map_err(Fault::from)?;
        scratch.reserve_entry(limits, self.index, self.body, false, scalars.len())?;
        check_execution_cancel(self.cancel)
            .and_then(|()| match self.operation {
                ScalarProtocol::Hash(ty) => hash_scalar(self.cancel, ty, scalars[0]),
                ScalarProtocol::EqI32 => Ok(u64::from(scalars[0] as i32 == scalars[1] as i32)),
            })
            .map_err(|fault| {
                ExecutionError::at(fault, Some(Location::entry(self.code, self.index)))
            })
    }
}

impl<'image> Execution<'image> {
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
        self.check_cancel()?;
        // SAFETY: the exact function-typed Native argument is still rooted in
        // the outer outgoing bank. No bank or heap borrow spans the callback.
        let resolved = unsafe { resolve_closure(self.image, self.heap, receiver, |_| true) }?;
        self.reenter_admitted(
            resolved.index,
            resolved.retained.cloned(),
            resolved.body.closure_captures.is_some().then_some(receiver),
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

    /// Run a selected script callback, publishing a reference result into a
    /// caller root before releasing the nested frame. Scalar and Unit
    /// results do not require a destination.
    pub(super) fn reenter_scoped(
        &mut self,
        target: ClosureTarget,
        arguments: EntryArguments<'_>,
        result_slot: Option<usize>,
    ) -> Result<ScopedReturn, ExecutionError> {
        self.reenter_selected(target, arguments, |execution, floor, origin| {
            execution.drive_scoped(floor, origin, result_slot)
        })
    }

    pub(super) fn scalar_entry(&self, target: ClosureTarget) -> Option<ScalarEntry<'image>> {
        let ClosureTarget::Exact(index) = target else {
            return None;
        };
        let body = self.image.code.body(index)?;
        let operation = body.scalar_protocol?;
        self.can_elide_protocol_frame().then_some(ScalarEntry {
            index,
            body,
            operation,
            code: &self.image.code,
            cancel: self.cancel,
        })
    }

    fn can_elide_protocol_frame(&self) -> bool {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return false;
        }
        !self.native_enabled() && self.observation.is_none()
    }

    /// # Safety
    /// `receiver` is rooted in this heap below the nested frame. `arguments`
    /// must be validated against the exact signature used for admission.
    pub(super) unsafe fn reenter_scoped_closure(
        &mut self,
        receiver: GcSlot,
        arguments: EntryArguments<'_>,
        matches_signature: impl FnOnce(&Signature) -> bool,
        result_slot: Option<usize>,
    ) -> Result<ScopedReturn, ExecutionError> {
        self.check_cancel()?;
        // SAFETY: the receiver stays in its caller's live root scope.
        let resolved =
            unsafe { resolve_closure(self.image, self.heap, receiver, matches_signature) }?;
        let captures = resolved.body.closure_captures.is_some().then_some(receiver);
        self.reenter_admitted(
            resolved.index,
            resolved.retained.cloned(),
            captures,
            arguments,
            |execution, floor, origin| execution.drive_scoped(floor, origin, result_slot),
        )
    }

    fn drive_scoped(
        &mut self,
        floor: usize,
        origin: &mut FaultOrigin,
        result_slot: Option<usize>,
    ) -> Result<ScopedReturn, Fault> {
        let RunOutcome::Complete(returned) =
            self.drive_until_boundary(floor, ReturnBoundary::External, origin, None, true)?
        else {
            return Err(Fault::SuspensionUnavailable);
        };
        // SAFETY: the return bank and any literals leased by the nested
        // frame are live until this callback publishes into the caller's slot.
        unsafe { self.publish_scoped(returned, result_slot) }
    }

    /// # Safety
    /// Any returned reference must be live in this execution. A destination
    /// must be reserved by the enclosing Native scope below the nested roots.
    pub(super) unsafe fn publish_scoped(
        &mut self,
        returned: Returned,
        result_slot: Option<usize>,
    ) -> Result<ScopedReturn, Fault> {
        debug_assert!(result_slot.is_none_or(|dst| dst < self.heap.scoped_base()));
        match returned {
            Returned::Ref(slot) => {
                let dst = result_slot.ok_or(Fault::InvalidCallable)?;
                if slot.is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                // SAFETY: the caller keeps the source alive and owns the destination.
                unsafe { self.heap.scoped_set(dst, slot) };
                Ok(ScopedReturn::Ref)
            }
            Returned::Scalar(bits) => Ok(ScopedReturn::Scalar(bits)),
            Returned::Unit => Ok(ScopedReturn::Unit),
        }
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
        self.check_cancel()?;
        let index = match target {
            ClosureTarget::Named(slot) => {
                self.image.body_index(slot).ok_or(Fault::InvalidCallable)?
            }
            ClosureTarget::Exact(body) => body,
        };
        self.reenter_admitted(index, None, None, arguments, run)
    }

    fn reenter_admitted<R>(
        &mut self,
        index: BodyIndex,
        retained: Option<Arc<CodeLease>>,
        receiver: Option<GcSlot>,
        arguments: EntryArguments<'_>,
        run: impl FnOnce(&mut Self, usize, &mut FaultOrigin) -> Result<R, Fault>,
    ) -> Result<R, ExecutionError> {
        let mut suffix = Reentry::new(self)?;
        let execution = &mut suffix.execution;
        let mut origin = FaultOrigin::Instruction;
        let result = execution
            .enter_body(index, retained, receiver, arguments)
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
    fn check(scratch: &Scratch) -> Result<(), Fault> {
        // The VM frame budget does not account for recursively entered Rust
        // stack frames. The depth ceiling also applies on Wasm and Miri.
        if scratch.reentry_depth >= MAX_REENTRY_DEPTH || !has_rust_stack() {
            return Err(Fault::NativeStackOverflow);
        }
        Ok(())
    }

    fn new(execution: &'run mut Execution<'vm>) -> Result<Self, Fault> {
        Self::check(execution.scratch)?;
        let scratch = &mut execution.scratch;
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
