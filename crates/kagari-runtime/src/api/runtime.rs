pub(crate) mod completion;
pub(crate) mod conversion;
mod debug;
pub(crate) mod diagnostics;
mod driving;
pub(crate) mod dynamic;
pub(crate) mod entry;
mod host;
mod native;
pub(crate) mod reflection;

#[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
use std::sync::Weak;
use std::{any::Any, marker::PhantomData, sync::Arc, task::Waker};

#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::{Schedule, Statistics, Stress};
use kagari_base::cancellation::CancellationToken;

use crate::{
    compact::jit::BackendCounts,
    scalar::ArrayElement,
    vm::{
        ExecutionError, Fault, Location, TypedRoot, Value, Vm,
        conversion::types::{ConversionLimits, ValueDecode, ValueEncode, ValueReference},
        driver::{DriveStatus, TaskHandle, TaskOrigin, TaskOutcome, TaskScope, events::TaskEvent},
        watchdog::{ExecutionCancel, Watch, Watchdog},
    },
};

use self::conversion::{BorrowRoot, CallParameters, CallResult};
use super::{
    program::{AsyncFunc, ScopedFunc, TypedFunc},
    value::{
        ArrayRoot, CallbackRoot, FutureRoot, Parameter, StringRoot, TaskScopeRoot, ValueRoot,
        ValueType,
    },
};

/// One exclusively driven actor. It can only execute its installed lineage;
/// callers get typed leases and never a borrow of the VM or generic heap access.
pub struct Runtime {
    vm: Vm,
    watchdog: Option<Watch>,
}

impl Runtime {
    /// Attach a trusted fixed-frame executor to this actor. The selector
    /// receives actor ID, defining image and wire body. Zero declines.
    /// `limit` bounds logical depth across both tiers and Host reentry.
    /// Use `u32::MAX` to rely on the actor's execution storage budget.
    ///
    /// # Safety
    /// The selected code must implement the exact verified body in this
    /// instance's memory. The synchronous driver must never retain pointers,
    /// access another activation or resume an instance after an engine trap.
    #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
    pub unsafe fn install_wasm(
        &mut self,
        actor: u32,
        limit: u32,
        select: fn(u32, u64, u32) -> u32,
        invoke: unsafe fn(u32, u32, u32, u32, u32) -> i32,
    ) -> u64 {
        self.vm.install_wasm(actor, limit, select, invoke)
    }

    /// Defining image, wire body and weak lease for each active binding.
    #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
    pub fn wasm_units(&self) -> impl Iterator<Item = (u64, u32, Weak<dyn Any>)> + '_ {
        self.vm.wasm_units()
    }

    /// Non-reentrant signal reader sampled only at execution polls.
    #[cfg(all(
        feature = "wasm-backend",
        feature = "cancellation",
        target_arch = "wasm32"
    ))]
    pub fn wasm_signal(&mut self, sample: fn(u32) -> bool) {
        self.vm.wasm_signal(sample);
    }

    /// Number of compiled and interpreted fresh entries since installation.
    #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
    pub fn wasm_entries(&self) -> (u64, u64) {
        self.vm.wasm_entries()
    }

    pub(super) fn new(vm: Vm) -> Self {
        Self { vm, watchdog: None }
    }

    /// Borrow the Rust value supplied at construction. Returns `None` if this
    /// actor has no data or its concrete type differs from `T`.
    pub fn actor_data<T: Any + Send>(&self) -> Option<&T> {
        self.vm.actor_data.get().ok()
    }

    /// Edit this actor's Rust value between drives. Returns `None` for absent
    /// data or a different concrete type. A borrowed call retains the actor
    /// until completion or drop.
    pub fn actor_data_mut<T: Any + Send>(&mut self) -> Option<&mut T> {
        self.vm.actor_data.get_mut().ok()
    }

    /// Set the bounds applied to each owned value conversion on this actor.
    pub fn with_conversion_limits(mut self, limits: ConversionLimits) -> Self {
        self.vm.conversion_limits = limits;
        self
    }

    /// Run a full collection between drives and release empty heap pages and
    /// unused root storage. Parked tasks and live handles remain protected.
    /// Reports collection failures without running tasks or adopting new code.
    pub fn collect_idle(&mut self) -> Result<(), ExecutionError> {
        // SAFETY: the exclusive Runtime borrow excludes execution and raw
        // loans. Static cells, parked state and public handles are registered.
        unsafe { self.vm.heap.collect_idle() }.map_err(Fault::from)?;
        Ok(())
    }

    /// Start an actor-local schedule at the normal collection safepoints.
    #[cfg(feature = "gc-stress")]
    pub fn set_gc_stress(&mut self, schedule: Schedule) {
        self.vm.heap.stress = Some(Stress::new(schedule));
    }

    /// Snapshot the actor's active stress schedule.
    #[cfg(feature = "gc-stress")]
    pub fn gc_stress_statistics(&self) -> Option<Statistics> {
        self.vm.heap.stress.as_ref().map(Stress::statistics)
    }

    /// Number of Runtime transfers into JIT code, including faulted entries.
    ///
    /// The SDK's diagnostic `jit-entry-counts` feature also counts private
    /// JIT machine calls. Neither mode counts expanded calls or AOT entries.
    pub fn jit_entries(&self) -> u64 {
        self.vm.jit_entries()
    }

    /// Number of Compact AOT entries started by this actor, including faulted calls.
    pub fn aot_entries(&self) -> u64 {
        self.vm.aot_entries()
    }

    /// Explicit diagnostic control for testing the public C entry, including
    /// frame admission and recovery. Independent of counters and tier sampling.
    #[cfg(feature = "jit-call-controls")]
    pub fn set_public_jit_entries(&mut self, enabled: bool) {
        self.vm.set_public_jit_entries(enabled);
    }

    /// Count Runtime entries without changing JIT binding or tier sampling.
    /// Expanded operations and private native calls do not reenter Runtime.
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

    /// Invoke a retained function value on its originating actor.
    pub fn call_callback<A: CallParameters, R: CallResult>(
        &mut self,
        callback: &CallbackRoot<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<R, ExecutionError> {
        self.call_callback_with_cancel(callback, inputs, &CancellationToken::default())
    }

    /// Adopt the current publication and invoke a retained function under `cancel`.
    pub fn call_callback_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        callback: &CallbackRoot<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            conversion::invoke_callback(vm, callback, inputs, cancel, |vm, root, args| {
                vm.run_callback(root, args, cancel)
            })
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
    pub fn submit<A: CallParameters, R: CallResult>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<Task<R>, ExecutionError> {
        self.submit_with_cancel(function, inputs, &CancellationToken::default())
    }

    /// Cancel factory evaluation and admission with `cancel`. After admission
    /// use `Task::cancel` to stop the task.
    pub fn submit_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<Task<R>, ExecutionError> {
        let future = self.create_future(function, inputs, cancel)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        Task::admit(&mut self.vm, &future, None)
    }

    /// Evaluate the factory once in the current image, without claiming or
    /// queueing its result. Scopes admit this value, not a deferred factory.
    pub fn create_future<A: CallParameters, R: CallResult>(
        &mut self,
        function: AsyncFunc<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<FutureRoot<R>, ExecutionError> {
        self.call_with_cancel(function.0, inputs, cancel)
    }

    /// Decode a task outcome on this actor. The cached result stays rooted
    /// for other observers. Each read of an owned value makes a fresh copy.
    pub fn read_outcome<R: CallResult>(
        &mut self,
        outcome: &Outcome<R>,
    ) -> Result<R, ExecutionError> {
        self.read_outcome_with_cancel(outcome, &CancellationToken::default())
    }

    /// Check cancellation before decoding an outcome. A cached execution
    /// failure keeps its original cause and location even if this read is
    /// cancelled. Only the owning actor can decode reference results.
    pub fn read_outcome_with_cancel<R: CallResult>(
        &mut self,
        outcome: &Outcome<R>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let value = outcome.outcome.as_ref().clone()?;
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            if let Value::Ref(root) = &value {
                vm.heap.root_slot(root.root()).map_err(Fault::from)?;
            }
            Ok(R::finish(value, vm, cancel)?)
        })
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

    /// Convert a Rust structural value into an independently rooted script value.
    pub fn encode_value<T: ValueReference + ValueEncode>(
        &mut self,
        value: T,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<ValueRoot<T>, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| vm.encode_value(value, limits, cancel))
            .map(ValueRoot::new)
            .map_err(Into::into)
    }

    /// Copy a record from a verified root owned by this actor.
    pub fn decode_value<T: ValueReference + ValueDecode>(
        &mut self,
        value: &ValueRoot<T>,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<T, ExecutionError> {
        let root = value.root.clone();
        self.with_execution_cancel(cancel, |vm, cancel| vm.decode_value(root, limits, cancel))
            .map_err(Into::into)
    }

    /// Allocate and root a Rust string in this actor without entering script.
    pub fn root_string(&mut self, text: &str) -> Result<StringRoot, ExecutionError> {
        self.root_string_with_cancel(text, &CancellationToken::default())
    }

    /// Copy and root a string with cooperative cancellation.
    pub fn root_string_with_cancel(
        &mut self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<StringRoot, ExecutionError> {
        let root = self.vm.root_string(text, cancel)?;
        Ok(StringRoot(TypedRoot {
            ty: StringRoot::ty(),
            root,
        }))
    }

    /// Borrow a string or dense numeric array without copying. Reject foreign or expired roots.
    ///
    /// ```compile_fail,E0502
    /// use kagari_runtime::compact::{ArrayRoot, Runtime};
    ///
    /// fn overlap(actor: &mut Runtime, root: &ArrayRoot<u8>) {
    ///     let bytes = actor.borrow(root).unwrap();
    ///     actor.borrow_mut(root).unwrap().fill(0);
    ///     println!("{bytes:?}");
    /// }
    /// ```
    pub fn borrow<R: BorrowRoot>(&self, root: &R) -> Result<&R::View, ExecutionError> {
        root.view(self)
    }

    /// Borrow a dense numeric array exclusively. Reject foreign or expired roots.
    /// Writes are visible through all aliases after the loan.
    pub fn borrow_mut<T: ArrayElement>(
        &mut self,
        array: &ArrayRoot<T>,
    ) -> Result<&mut [T], ExecutionError> {
        let heap = &mut self.vm.heap;
        let slot = heap.root_slot(array.root.root()).map_err(Fault::from)?;
        // SAFETY: only this actor can access the rooted array and the
        // exclusive actor borrow prevents all other access during the loan.
        unsafe { heap.array_slice_mut(slot) }.map_err(|error| Fault::from(error).into())
    }
}

impl TaskScope {
    /// Root this scope as an argument for its owning actor, without transferring ownership.
    pub fn handle(&self, actor: &mut Runtime) -> Result<TaskScopeRoot, ExecutionError> {
        Ok(TaskScopeRoot(actor.vm.task_scope_root(self)?))
    }

    /// Claim an already evaluated Future without executing its body. A failed
    /// admission leaves the Future available to any legitimate alias.
    pub fn spawn<R: CallResult>(
        &self,
        actor: &mut Runtime,
        future: &FutureRoot<R>,
    ) -> Result<Task<R>, ExecutionError> {
        Task::admit(&mut actor.vm, future, Some(self))
    }

    /// Close this scope and retire its active tasks on the owning actor.
    pub fn close(&self, actor: &mut Runtime) -> Result<(), ExecutionError> {
        actor.vm.close_task_scope(self).map_err(Into::into)
    }
}

/// The driver owns the queued/parked state. This typed handle can only request
/// cancellation and obtain a lease on the terminal result.
pub struct Task<R> {
    handle: TaskHandle,
    result: PhantomData<fn() -> R>,
}

impl<R: CallResult> Task<R> {
    fn admit(
        vm: &mut Vm,
        future: &FutureRoot<R>,
        scope: Option<&TaskScope>,
    ) -> Result<Self, ExecutionError> {
        Ok(Self {
            handle: vm.admit_task(&future.root, scope, R::TASK_OUTPUT)?,
            result: PhantomData,
        })
    }
}

impl<R> Task<R> {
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
        self.outcome.as_ref().as_ref().cloned().map(R::read)
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;
    use kagari_source::source::SourceFile;

    use crate::{
        api::{compact_fixture::compile_fixture, tests::stripped},
        compact::{ArrayRoot, RuntimeLimits},
        native::bundled::CompactProviders,
    };

    #[test]
    fn retained_script_arrays_reach_the_eight_mib_poll() {
        const MIB: usize = 1024 * 1024;
        let cancel = CancellationToken::default();
        let source = include_str!("../../tests/fixtures/young-interval.kgr");
        let draft = compile_fixture(
            SourceFile::new("young-interval.kgr", source),
            None,
            &[],
            &cancel,
        );
        let program = CompactProviders::core(&cancel)
            .unwrap()
            .into_engine()
            .link(stripped(draft, &cancel), &cancel)
            .unwrap();
        let fill = program.bind::<(u64,), ArrayRoot<u64>>("fill").unwrap();
        let mut actor = program.runtime(RuntimeLimits::default());
        let mut roots = Vec::new();
        let mut carry = 0;
        for mib in [2, 4, 6] {
            let count = (mib * MIB - carry - 1024 - 8) / 8;
            let data = actor.call(fill, (count as u64,)).unwrap();
            assert!(!actor.vm.heap.collection_due_for(1023));
            assert!(actor.vm.heap.collection_due_for(1024));
            // An individual 1 KiB request has a known estimate. It is
            // committed only after the poll, in the following interval.
            let trigger = actor.call(fill, (127,)).unwrap();
            carry = 1024;
            let room = (mib + 2) * MIB - carry;
            assert!(!actor.vm.heap.collection_due_for(room - 1));
            assert!(actor.vm.heap.collection_due_for(room));
            roots.push((data, trigger, count));
        }
        actor.collect_idle().unwrap();
        for (data, trigger, count) in roots {
            assert_eq!(actor.borrow(&data).unwrap()[count - 1], count as u64);
            assert_eq!(actor.borrow(&trigger).unwrap(), &[127; 127]);
        }
    }
}
