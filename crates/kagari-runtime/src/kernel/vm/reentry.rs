//! A synchronous Native callback owns only the suffix it adds to Scratch.

#[cfg(all(not(target_family = "wasm"), not(miri)))]
use stacker::remaining_stack;

use kagari_exec::ids::FunctionRef;

use crate::kernel::{
    code::BodyIndex,
    heap::{GcSlot, callables::Callable},
};

use super::{
    Argument, EntryArguments, Execution, ExecutionError, Fault, FaultOrigin, Value,
    statics::{abandoned_initializer, initializer_failure},
};

const MAX_REENTRY_DEPTH: u8 = 32;

impl Execution<'_> {
    /// # Safety
    /// `receiver` must be a live, function-typed argument rooted below the
    /// nested frame, in this execution's heap and lineage.
    pub(super) unsafe fn reenter(
        &mut self,
        receiver: GcSlot,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        // SAFETY: the exact function-typed Native argument is still rooted in
        // the outer outgoing bank. No bank or heap borrow spans the callback.
        let target = unsafe { self.heap.callable(receiver) }.ok_or(Fault::InvalidCallable)?;
        self.reenter_target(target, Some(receiver), EntryArguments::Ingress(arguments))
    }

    pub(super) fn reenter_named(
        &mut self,
        slot: FunctionRef,
        arguments: EntryArguments<'_>,
    ) -> Result<Value, ExecutionError> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        self.reenter_target(Callable::Named(slot), None, arguments)
    }

    pub(super) fn reenter_exact(
        &mut self,
        body: BodyIndex,
        arguments: EntryArguments<'_>,
    ) -> Result<Value, ExecutionError> {
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        let lease = self.image.code.clone();
        self.reenter_target(Callable::Generated { lease, body }, None, arguments)
    }

    pub(super) fn with_native_suffix<R>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let suffix = Reentry::new(self)?;
        run(suffix.execution)
    }

    fn reenter_target(
        &mut self,
        target: Callable,
        receiver: Option<GcSlot>,
        arguments: EntryArguments<'_>,
    ) -> Result<Value, ExecutionError> {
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
        .and_then(|()| execution.run_from(suffix.frames, &mut origin));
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
