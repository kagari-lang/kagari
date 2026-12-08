use std::{any::Any, marker::PhantomData, sync::Arc, task::Waker};

use kagari_base::cancellation::CancellationToken;

use crate::kernel::{
    code::ProgramImage,
    heap::{GcHeap, page::PagePool, storage::StringBuilder},
    scalar::Scalar,
    task::Completion,
    vm::{
        ExecutionError, Fault, Limits, TypedRoot, Value, Vm,
        driver::{DriveStatus, TaskHandle, TaskOutcome},
        poll_heap,
        publication::SharedProgram as Publication,
    },
};

use super::{
    program::{AsyncFunc, ScopedFunc, TypedFunc},
    value::{Parameter, Parameters, PendingScalar, StringRoot, ValueType},
};

const STRING_COPY_BYTES: usize = 4096;

/// One exclusively driven actor. It can only execute its installed lineage;
/// callers get typed leases and never a borrow of the VM or generic heap access.
pub(in crate::kernel) struct Runtime {
    vm: Vm,
}

impl Runtime {
    pub(super) fn dedicated(image: Arc<ProgramImage>, limits: Limits, pages: PagePool) -> Self {
        Self::with_pages(Vm::dedicated(image, limits), pages)
    }

    pub(super) fn actor(publication: Arc<Publication>, limits: Limits, pages: PagePool) -> Self {
        Self::with_pages(Vm::actor(publication, limits), pages)
    }

    fn with_pages(mut vm: Vm, pages: PagePool) -> Self {
        // Install the pool before any roots or objects exist.
        vm.heap = GcHeap::with_page_pool(pages);
        Self { vm }
    }

    pub(in crate::kernel) fn call<A: Parameters, R: ValueType>(
        &mut self,
        function: TypedFunc<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let args = A::encode(inputs);
        let result = self.vm.run_named(&function.entry, args.as_ref(), cancel)?;
        Ok(R::read(&result))
    }

    /// Lend `value` as the leading parameter for one synchronous entry. The
    /// VM revokes the scoped slot on exit and rejects any attempt to retain it.
    pub(in crate::kernel) fn scope_host<T: Any + Send, A: Parameters, R: ValueType>(
        &mut self,
        function: &ScopedFunc<T, A, R>,
        value: &mut T,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let args = A::encode(inputs);
        let result = self.vm.run_scoped_host(
            &function.schema,
            value,
            &function.entry,
            args.as_ref(),
            cancel,
        )?;
        Ok(R::read(&result))
    }

    /// Select and run the factory now, then reserve its cold Future for the
    /// scheduler. A later publication cannot replace the selected resume body.
    pub(in crate::kernel) fn submit<A: Parameters, R: ValueType>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<Task<R>, ExecutionError> {
        let args = A::encode(inputs);
        let Value::Ref(future) = self
            .vm
            .run_named(&function.0.entry, args.as_ref(), cancel)?
        else {
            return Err(Fault::InvalidEntry.into());
        };
        cancel.check().map_err(|_| Fault::Cancelled)?;
        let handle = self.vm.start_task(&future)?;
        Ok(Task {
            handle,
            result: PhantomData,
        })
    }

    pub(in crate::kernel) fn drive_bounded(&mut self, budget: usize) -> Result<DriveStatus, Fault> {
        self.vm.drive_bounded(budget)
    }

    /// Arm a one-shot host wake after `Waiting` and before sleeping. Already
    /// queued readiness is rechecked; waking only requests another drive.
    pub(in crate::kernel) fn set_task_waker(&mut self, waker: Waker) {
        self.vm.set_task_waker(waker);
    }

    /// Create a same-actor pending input and a detached Rust completion endpoint.
    pub(in crate::kernel) fn pending_scalar<T: Scalar>(
        &mut self,
    ) -> Result<(PendingScalar<T>, ScalarCompletion<T>), Fault> {
        let (root, endpoint) = self.vm.pending_future(T::ty())?;
        Ok((
            PendingScalar::new(root),
            ScalarCompletion {
                endpoint,
                output: PhantomData,
            },
        ))
    }

    /// Allocate and root a Rust string in this actor without entering script.
    pub(in crate::kernel) fn root_string(
        &mut self,
        mut text: &str,
        cancel: &CancellationToken,
    ) -> Result<StringRoot, Fault> {
        let len = u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)?;
        let heap = &mut self.vm.heap;
        let mut builder = StringBuilder::new_with_poll(len, |bytes| {
            // SAFETY: there are no running frames at this exclusive entry.
            // Cold/parked tasks and static cells already have registered roots.
            unsafe { poll_heap(heap, &[], cancel, bytes) }
        })?;
        while !text.is_empty() {
            cancel.check().map_err(|_| Fault::Cancelled)?;
            let split = text.floor_char_boundary(STRING_COPY_BYTES);
            let (chunk, rest) = text.split_at(split);
            builder.push(chunk);
            text = rest;
        }
        cancel.check().map_err(|_| Fault::Cancelled)?;
        let slot = heap.finish_string(builder)?;
        // SAFETY: the string is live in this heap and no collection intervened.
        let root = unsafe { heap.root(slot) }?;
        Ok(StringRoot(TypedRoot {
            ty: StringRoot::ty(),
            root,
        }))
    }

    /// Read a lease from this actor. The borrow excludes collection and script
    /// execution, and the root check rejects foreign or expired heap authority.
    pub(in crate::kernel) fn string(&self, value: &StringRoot) -> Result<&str, Fault> {
        let heap = &self.vm.heap;
        let slot = heap.root_slot(value.0.root())?;
        // SAFETY: the root resolved in this heap, and the heap borrow excludes GC.
        Ok(unsafe { heap.string(slot) }?)
    }
}

/// A producer that can complete from another thread without touching the actor.
/// Dropping an unfinished endpoint cancels the pending value.
pub(in crate::kernel) struct ScalarCompletion<T> {
    endpoint: Completion,
    output: PhantomData<fn(T)>,
}

impl<T: Scalar> ScalarCompletion<T> {
    /// Returns false when completion or retirement already won.
    pub(in crate::kernel) fn complete(&self, value: T) -> Result<bool, Fault> {
        let value = if T::TYPE == <() as Scalar>::TYPE {
            Value::Unit
        } else {
            Value::Scalar(value.encode())
        };
        self.endpoint.complete(value)
    }
}

/// The driver owns the queued/parked state. This typed handle can only request
/// cancellation and read the detached terminal result.
pub(in crate::kernel) struct Task<R> {
    handle: TaskHandle,
    result: PhantomData<fn() -> R>,
}

impl<R: ValueType> Task<R> {
    pub(in crate::kernel) fn cancel(&self) {
        self.handle.cancel();
    }

    pub(in crate::kernel) fn outcome(&self) -> Option<Outcome<R>> {
        Some(Outcome {
            outcome: self.handle.outcome()?,
            result: PhantomData,
        })
    }
}

/// Owns a lease on the cached outcome, including its root if any. Errors keep
/// their original execution location; no actor borrow is needed to observe them.
pub(in crate::kernel) struct Outcome<R> {
    outcome: Arc<TaskOutcome>,
    result: PhantomData<fn() -> R>,
}

impl<R: ValueType> Outcome<R> {
    pub(in crate::kernel) fn result(&self) -> Result<R, &ExecutionError> {
        self.outcome.as_ref().as_ref().map(R::read)
    }
}
