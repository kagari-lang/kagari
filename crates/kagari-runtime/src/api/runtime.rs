pub(crate) mod conversion;
mod debug;
pub(crate) mod diagnostics;
pub(crate) mod dynamic;
pub(crate) mod entry;
mod host;
mod native;
pub(crate) mod reflection;

use std::{any::Any, marker::PhantomData, sync::Arc, task::Waker};

use kagari_base::cancellation::CancellationToken;

use crate::host::HostError;
use crate::{
    code::ProgramImage,
    compact::jit::BackendCounts,
    heap::{page::PagePool, storage::StringBuilder},
    scalar::Scalar,
    task::Completion,
    vm::{
        ExecutionError, Fault, Location, RuntimeLimits, TypedRoot, Value, Vm,
        check_execution_cancel,
        driver::{DriveStatus, TaskHandle, TaskOrigin, TaskOutcome, TaskScope, events::TaskEvent},
        dto::types::{ConversionLimits, DtoDecode, DtoEncode, DtoReference},
        poll_heap,
        publication::SharedProgram as Publication,
        watchdog::{ExecutionCancel, Watch, Watchdog},
    },
};

use self::conversion::{CallParameters, CallResult};
use super::{
    program::{AsyncFunc, ScopedFunc, TypedFunc},
    value::{DtoRoot, FutureRoot, Parameter, Parameters, StringRoot, TaskScopeRoot, ValueType},
};

const STRING_COPY_BYTES: usize = 4096;

/// One exclusively driven actor. It can only execute its installed lineage;
/// callers get typed leases and never a borrow of the VM or generic heap access.
pub struct Runtime {
    vm: Vm,
    watchdog: Option<Watch>,
}

impl Runtime {
    pub(super) fn dedicated(
        image: Arc<ProgramImage>,
        limits: RuntimeLimits,
        pages: PagePool,
    ) -> Self {
        Self::with_pages(Vm::dedicated(image, limits), pages)
    }

    pub(super) fn actor(
        publication: Arc<Publication>,
        limits: RuntimeLimits,
        pages: PagePool,
    ) -> Self {
        Self::with_pages(Vm::actor(publication, limits), pages)
    }

    fn with_pages(mut vm: Vm, pages: PagePool) -> Self {
        // Install the pool before any roots or objects exist.
        vm.heap.use_page_pool(pages);
        Self { vm, watchdog: None }
    }

    /// Set the bounds applied to each owned value conversion on this actor.
    pub fn with_conversion_limits(mut self, limits: ConversionLimits) -> Self {
        self.vm.conversion_limits = limits;
        self
    }

    /// Number of Compact JIT entries started by this actor, including faulted
    /// calls. AOT entries are not counted.
    pub fn jit_entries(&self) -> u64 {
        self.vm.jit_entries()
    }

    /// Number of Compact AOT entries started by this actor, including faulted calls.
    pub fn aot_entries(&self) -> u64 {
        self.vm.aot_entries()
    }

    /// Start or reset opt-in frame counting for untimed backend observation.
    pub fn start_backend_observation(&mut self) {
        self.vm.start_backend_observation();
    }

    /// End observation and return the frame counts, if it was enabled.
    pub fn take_backend_observation(&mut self) -> Option<BackendCounts> {
        self.vm.take_backend_observation()
    }

    /// Replace this actor's Compact JIT entry exclusions. An empty slice clears them.
    ///
    /// Each location identifies an exact image and body; its instruction offset
    /// is ignored. The rule also applies to retained bodies in that image, but
    /// does not carry over to a replacement image or keep old code alive.
    /// Excluded entries run in the interpreter. If allocation fails, the previous
    /// exclusions remain in effect.
    pub fn set_jit_exclusions(&mut self, locations: &[&Location]) -> Result<(), ExecutionError> {
        self.vm.set_jit_exclusions(locations).map_err(Into::into)
    }

    /// Arm the next script call or drive. The host schedules `expire` on its
    /// own timer/worker. This replaces any unused arm; no request survives the
    /// activation, even when it finds no runnable work.
    pub fn arm_watchdog(&mut self) -> Watchdog {
        let (watch, endpoint) = Watch::arm();
        self.watchdog = Some(watch);
        endpoint
    }

    fn with_execution_cancel<T>(
        &mut self,
        cancel: &CancellationToken,
        run: impl FnOnce(&mut Vm, &CancellationToken) -> T,
    ) -> T {
        let watch = self.watchdog.take();
        let cancel = ExecutionCancel::new(cancel, watch.as_ref());
        run(&mut self.vm, cancel.token())
    }

    /// Invoke a typed handle in its lineage, using the actor's selected publication.
    pub fn call<A: CallParameters, R: CallResult>(
        &mut self,
        function: TypedFunc<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<R, ExecutionError> {
        self.call_with_cancel(function, inputs, &CancellationToken::default())
    }

    /// Invoke a typed handle with the supplied cancellation token.
    pub fn call_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        function: TypedFunc<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            let slot = vm.select_named(&function.entry, cancel)?;
            let value = A::execute(inputs, vm, cancel, None, |vm, args| {
                vm.run_current(slot, args, cancel)
            })?;
            Ok(R::finish(value, vm, cancel)?)
        })
    }

    /// Lend `value` as the leading parameter for one synchronous entry. The
    /// VM revokes the scoped slot on exit and rejects any attempt to retain it.
    /// The return type is a sealed script carrier, not a borrow of the payload.
    ///
    /// ```compile_fail,E0277
    /// use kagari_base::cancellation::CancellationToken;
    /// use kagari_runtime::compact::{Runtime, ScopedFunc};
    ///
    /// fn escape<'a>(
    ///     actor: &mut Runtime,
    ///     entry: &ScopedFunc<i32, (), &'a mut i32>,
    ///     payload: &'a mut i32,
    ///     cancel: &CancellationToken,
    /// ) -> &'a mut i32 {
    ///     actor.scope_host_with_cancel(entry, payload, (), cancel).unwrap()
    /// }
    /// ```
    pub fn scope_host<T: Any + Send, A: CallParameters, R: CallResult>(
        &mut self,
        function: &ScopedFunc<T, A, R>,
        value: &mut T,
        inputs: A::Arguments<'_>,
    ) -> Result<R, ExecutionError> {
        self.scope_host_with_cancel(function, value, inputs, &CancellationToken::default())
    }

    /// Lend a Host value for one cancellable synchronous call.
    pub fn scope_host_with_cancel<T: Any + Send, A: CallParameters, R: CallResult>(
        &mut self,
        function: &ScopedFunc<T, A, R>,
        value: &mut T,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            let slot = vm.select_named(&function.entry, cancel)?;
            let result = A::execute(inputs, vm, cancel, None, |vm, args| {
                vm.run_selected_host(&function.schema, value, slot, args, cancel)
            })?;
            Ok(R::finish(result, vm, cancel)?)
        })
    }

    /// Select and run the factory now, then reserve its cold Future for the
    /// scheduler. A later publication cannot replace the selected resume body.
    pub fn submit<A: Parameters, R: ValueType>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Inputs<'_>,
    ) -> Result<Task<R>, ExecutionError> {
        self.submit_with_cancel(function, inputs, &CancellationToken::default())
    }

    /// Cancel factory evaluation and admission with `cancel`. After admission
    /// use `Task::cancel` to stop the task.
    pub fn submit_with_cancel<A: Parameters, R: ValueType>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<Task<R>, ExecutionError> {
        let future = self.create_future(function, inputs, cancel)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        Ok(Task::new(self.vm.start_task(&future.root)?))
    }

    /// Evaluate the factory once in the current image, without claiming or
    /// queueing its result. Scopes admit this value, not a deferred factory.
    pub fn create_future<A: Parameters, R: ValueType>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<FutureRoot<R>, ExecutionError> {
        self.call_with_cancel(function.0, inputs, cancel)
    }

    /// Open a task scope owned by this actor. Dropping it requests cancellation.
    pub fn task_scope(&mut self) -> TaskScope {
        self.vm.open_task_scope()
    }

    /// Drain a managed script Task failure or the trailing overflow count.
    /// Failure reporting does not depend on whether script awaited the Task.
    pub fn take_task_event(&mut self) -> Option<TaskEvent> {
        self.vm.take_task_event()
    }

    /// Run ready work until it completes or waits for an unfinished Future.
    /// Loops and calls do not yield automatically; a ready await continues inline.
    /// An armed watchdog can stop the drive while leaving other queued work intact.
    pub fn drive_ready(&mut self) -> Result<DriveStatus, ExecutionError> {
        self.vm
            .drive_watched(self.watchdog.take().as_ref())
            .map_err(Into::into)
    }

    /// Arm a one-shot host wake after `Waiting` and before sleeping. Already
    /// queued readiness is rechecked; waking only requests another drive.
    pub fn set_task_waker(&mut self, waker: Waker) {
        self.vm.set_task_waker(waker);
    }

    /// Create a same-actor pending input and a detached Rust completion endpoint.
    pub fn pending_scalar<T: Scalar>(
        &mut self,
    ) -> Result<(FutureRoot<T>, ScalarCompletion<T>), ExecutionError> {
        let (root, endpoint) = self.vm.pending_future(T::ty())?;
        Ok((FutureRoot::new(root), ScalarCompletion::new(endpoint)))
    }

    /// Create an actor-local, one-shot `Future<String>` and its detached producer.
    /// Pass the input to a typed script entry; the actor materializes the
    /// managed string when it drives the wait.
    pub fn pending_string(
        &mut self,
    ) -> Result<(FutureRoot<StringRoot>, StringCompletion), ExecutionError> {
        let (root, endpoint) = self.vm.pending_future(StringRoot::ty())?;
        Ok((FutureRoot::new(root), StringCompletion::new(endpoint)))
    }

    /// Create a separate one-shot input in this actor for an existing producer.
    /// Cancelling a wait does not cancel the producer or its other inputs.
    /// An input created after completion observes the original Rust string.
    pub fn pending_string_waiter(
        &mut self,
        producer: &StringCompletion,
    ) -> Result<FutureRoot<StringRoot>, ExecutionError> {
        Ok(FutureRoot::new(
            self.vm.pending_string_waiter(&producer.endpoint)?,
        ))
    }

    /// Convert a Rust structural value into an independently rooted script value.
    pub fn encode_dto<T: DtoReference + DtoEncode>(
        &mut self,
        value: T,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<DtoRoot<T>, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| vm.encode_dto(value, limits, cancel))
            .map(DtoRoot::new)
            .map_err(Into::into)
    }

    /// Copy a DTO from a verified root owned by this actor.
    pub fn decode_dto<T: DtoReference + DtoDecode>(
        &mut self,
        value: &DtoRoot<T>,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<T, ExecutionError> {
        let root = TypedRoot {
            ty: value.root.ty().clone(),
            root: value.root.root().clone(),
        };
        self.with_execution_cancel(cancel, |vm, cancel| vm.decode_dto(root, limits, cancel))
            .map_err(Into::into)
    }

    /// Allocate and root a Rust string in this actor without entering script.
    pub fn root_string(
        &mut self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<StringRoot, ExecutionError> {
        self.allocate_string(text, cancel).map_err(Into::into)
    }

    fn allocate_string(
        &mut self,
        mut text: &str,
        cancel: &CancellationToken,
    ) -> Result<StringRoot, Fault> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        let len = u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)?;
        let heap = &mut self.vm.heap;
        let mut builder = StringBuilder::new_with_poll(len, |bytes| {
            // SAFETY: there are no running frames at this exclusive entry.
            // Cold/parked tasks and static cells already have registered roots.
            unsafe { poll_heap(heap, &[], bytes) }
        })?;
        while !text.is_empty() {
            check_execution_cancel(cancel)?;
            let split = text.floor_char_boundary(STRING_COPY_BYTES);
            let (chunk, rest) = text.split_at(split);
            builder.push(chunk);
            text = rest;
        }
        check_execution_cancel(cancel)?;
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
    pub fn string(&self, value: &StringRoot) -> Result<&str, ExecutionError> {
        let heap = &self.vm.heap;
        let slot = heap.root_slot(value.0.root()).map_err(Fault::from)?;
        // SAFETY: the root resolved in this heap, and the heap borrow excludes GC.
        unsafe { heap.string(slot) }.map_err(|error| Fault::from(error).into())
    }
}

impl TaskScope {
    /// Root this scope as an argument for its owning actor, without transferring ownership.
    pub fn handle(&self, actor: &mut Runtime) -> Result<TaskScopeRoot, ExecutionError> {
        Ok(TaskScopeRoot(actor.vm.task_scope_root(self)?))
    }

    /// Claim an already evaluated Future without executing its body. A failed
    /// admission leaves the Future available to any legitimate alias.
    pub fn spawn<R: ValueType>(
        &self,
        actor: &mut Runtime,
        future: &FutureRoot<R>,
    ) -> Result<Task<R>, ExecutionError> {
        Ok(Task::new(actor.vm.start_scoped_task(self, &future.root)?))
    }

    /// Close this scope and retire its active tasks on the owning actor.
    pub fn close(&self, actor: &mut Runtime) -> Result<(), ExecutionError> {
        actor.vm.close_task_scope(self).map_err(Into::into)
    }
}

/// A producer that can complete from another thread without touching the actor.
/// Dropping an unfinished endpoint cancels the pending value.
pub struct ScalarCompletion<T> {
    endpoint: Completion,
    output: PhantomData<fn(T)>,
}

impl<T: Scalar> ScalarCompletion<T> {
    pub(crate) fn new(endpoint: Completion) -> Self {
        Self {
            endpoint,
            output: PhantomData,
        }
    }

    /// Returns false when completion or retirement already won.
    pub fn complete(&self, value: T) -> Result<bool, ExecutionError> {
        let value = if T::TYPE == <() as Scalar>::TYPE {
            Value::Unit
        } else {
            Value::Scalar(value.encode())
        };
        self.endpoint.complete(value).map_err(Into::into)
    }

    /// Publish a host failure. Returns false after completion or retirement.
    pub fn fail(&self, error: HostError) -> bool {
        self.endpoint.fail(error)
    }
}

/// A detached producer for `Future<String>` inputs. It holds only Rust
/// completion state, never an actor or managed root. Dropping it unfinished
/// cancels outstanding inputs; dropping it after completion changes nothing.
pub struct StringCompletion {
    endpoint: Completion,
}

impl StringCompletion {
    pub(crate) fn new(endpoint: Completion) -> Self {
        Self { endpoint }
    }

    /// Publish an owned Rust string from any thread without driving an actor.
    /// `Ok(true)` means the Rust value was accepted, not that any actor is
    /// still waiting or has materialized it. A second call returns `Ok(false)`
    /// without replacing the first value.
    pub fn complete(&self, value: String) -> Result<bool, ExecutionError> {
        self.endpoint.complete_string(value).map_err(Into::into)
    }

    /// Publish a host failure to every outstanding input for this producer.
    pub fn fail(&self, error: HostError) -> bool {
        self.endpoint.fail(error)
    }
}

/// The driver owns the queued/parked state. This typed handle can only request
/// cancellation and read the detached terminal result.
pub struct Task<R> {
    handle: TaskHandle,
    result: PhantomData<fn() -> R>,
}

impl<R: ValueType> Task<R> {
    fn new(handle: TaskHandle) -> Self {
        Self {
            handle,
            result: PhantomData,
        }
    }

    /// Return the detached identity of the callable selected at admission.
    pub fn origin(&self) -> &TaskOrigin {
        self.handle.admission_origin()
    }

    /// Request cooperative cancellation without driving the actor.
    pub fn cancel(&self) {
        self.handle.cancel();
    }

    /// Return a detached lease on the terminal result, if one has been published.
    pub fn outcome(&self) -> Option<Outcome<R>> {
        Some(Outcome {
            outcome: self.handle.outcome()?,
            result: PhantomData,
        })
    }
}

/// Owns a lease on the cached outcome, including its root if any. Errors keep
/// their original execution location; no actor borrow is needed to observe them.
pub struct Outcome<R> {
    outcome: Arc<TaskOutcome>,
    result: PhantomData<fn() -> R>,
}

impl<R: ValueType> Outcome<R> {
    /// Read the typed result or borrow the original execution failure.
    pub fn result(&self) -> Result<R, &ExecutionError> {
        self.outcome.as_ref().as_ref().map(R::read)
    }
}
