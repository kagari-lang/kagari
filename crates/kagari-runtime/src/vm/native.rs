//! Execute a linked Native with short payload loans and reentrant bank coordinates.

mod array_access;
mod buffer;
pub(crate) mod enumeration;
pub(crate) mod guard;
pub(crate) mod host;
mod numeric;
#[cfg(test)]
mod tests;
pub(crate) mod traced;
mod transfer;

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::layout::EnumStorage;
use kagari_bytecode::word::{ResultSlot, read::PreparedInstruction};
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
};

#[cfg(test)]
use super::ResultOwner;
#[cfg(test)]
use crate::{
    code::{BodyRef, ClosureTarget, Selection, interfaces::InterfaceTarget},
    native::binding::Script,
};

use crate::{
    api::{
        runtime::{
            completion::{Completion, PendingValue},
            conversion::{CallParameters, CallResult, invoke_callback},
            dynamic::{Value as DynamicValue, callback},
        },
        value::{CallbackRoot, NativeRoot, StringRoot},
    },
    code::{Descriptors, NativeMemberEntry, PreparedFunc, aggregate::NativeOptionLayout},
    heap::{
        GcError, GcHeap, GcSlot, InterfaceReceiver,
        roots::Root,
        storage::{
            NativeBuilder, NativeString,
            native::{MethodStrings, NativePayload},
        },
    },
    host::HostError,
    native::{
        binding::{
            Managed, ManagedOutput, NativeFault, NativeInvoker, NativeOutput, NativeRef,
            NativeValue, PendingNative, PreparedNativeCall, PreparedNativeResult,
            PreparedRefResult,
        },
        managed::NativeIdentity,
        payload::NativeData,
        shared::collections::ViewPayload,
        task::PreparedTaskOperation,
    },
    task::{Completion as Endpoint, PendingFuture, ProducerOwner},
};

use self::guard::{GuardFloor, GuardOwner};
use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, Returned, TypedRoot, Value, Vm,
    aggregate::value::Components,
    backtrace::ErrorTrace,
    call::{CallHandoff, Reply},
    conversion::{
        element::Types,
        types::{Conversion, Converted, ValueDecode, ValueEncode, ValueReference, reference},
    },
    driver::TaskOrigin,
    host::check_callback_retention,
    text::compare_utf8,
    valid_scalar,
};

impl Vm {
    pub(crate) fn run_native_member(
        &mut self,
        entry: NativeMemberEntry,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        self.view
            .revision
            .check_native_member(entry)
            .ok_or(Fault::InvalidEntry)?;
        Ok(self.with_execution([0, 0], cancel, |execution| {
            execution.call_native_selected(entry.slot, arguments)
        })?)
    }

    pub(crate) fn native_payload_tag<T: NativePayload>(&self, ty: &Ty) -> Result<u16, Fault> {
        self.view
            .revision
            .native_storage()
            .tag::<T>(ty)
            .map_err(|error| Fault::Native(error.into()))
    }

    pub(crate) fn native_allocation<T: NativePayload + NativeIdentity>(
        &self,
    ) -> Result<(Ty, u16), Fault> {
        self.view
            .revision
            .native_storage()
            .allocation::<T>()
            .map_err(|error| Fault::Native(error.into()))
    }
}

/// The live argument window excludes collection and reentry. Only a plain
/// callback with an exclusive context borrow may project writable tails.
#[derive(Clone, Copy)]
pub(crate) struct InputWindow<'a> {
    heap: &'a GcHeap,
    refs: &'a [GcSlot],
}

impl<'a> InputWindow<'a> {
    /// # Safety
    /// The adapter must use only live rooted slots of their linked types.
    /// The exclusive borrow covers all plain callback inputs together.
    pub(crate) unsafe fn plain(heap: &'a mut GcHeap, refs: &'a [GcSlot]) -> Self {
        Self { heap, refs }
    }

    pub(crate) fn slot(self, index: usize) -> GcSlot {
        self.refs[index]
    }

    pub(crate) fn string_at(self, index: usize) -> Result<&'a str, NativeFault> {
        let value = self.refs[index];
        // SAFETY: the checked String remains in the outgoing window. The heap
        // and its roots stay immutably borrowed for the returned view.
        Ok(unsafe { self.heap.string(value) }?)
    }
}

/// A checked, call-local view of Native arguments and managed storage.
/// The adapter, not the provider, chooses and decodes bank coordinates.
///
/// ```compile_fail,E0624
/// use kagari_runtime::compact::NativeCtx;
///
/// fn raw(cx: &NativeCtx<'_, '_>) -> u64 {
///     cx.scalar_at(0)
/// }
/// ```
pub struct NativeCtx<'call, 'vm> {
    execution: &'call mut Execution<'vm>,
    linked: &'call PreparedNativeCall,
    #[cfg(test)]
    displaced_edges: Vec<Root>,
}

impl<'call, 'vm> NativeCtx<'call, 'vm> {
    /// Attribute explicit failures to the requesting frame while it is still live.
    pub(crate) fn script_failure(&self, fault: Fault) -> NativeFault {
        let location = self.execution.script_requester();
        NativeFault::Execution(Arc::new(ExecutionError { fault, location }))
    }

    /// Capture up to 128 active script frames, innermost first.
    ///
    /// The snapshot owns only versioned symbols and word PCs, not script values.
    /// Source resolution is deferred until inspection. A direct host invocation
    /// without script frames returns an empty snapshot. Allocation can fail.
    pub fn capture_backtrace(&self) -> Result<ErrorTrace, NativeFault> {
        self.execution.capture_backtrace().map_err(Into::into)
    }

    pub(crate) fn task_operation(
        mut self,
        operation: &PreparedTaskOperation,
        base: usize,
    ) -> Result<NativeOutput, NativeFault> {
        let execution = &mut self.execution;
        let first = execution.scratch.refs[base];
        let value = match operation {
            PreparedTaskOperation::Pair(plan) => {
                let second = execution.scratch.refs[base + 1];

                let frame = *execution.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
                let origin = TaskOrigin::from_body(execution.body(frame));
                let upcoming = execution.heap.upcoming_future_bytes(2, 0)?;
                // SAFETY: both inputs and every live frame edge remain in Scratch.
                unsafe { execution.poll_heap(upcoming) }?;
                // SAFETY: the exact linked constructor operands remain rooted
                // in the outgoing window, with no collection before rooting.
                let root = unsafe {
                    let pair =
                        execution
                            .heap
                            .alloc_pair_future(plan.clone(), origin, [first, second])?;
                    execution.heap.root(pair)?
                };
                NativeValue::Ref(root)
            }
            PreparedTaskOperation::Cancel => {
                execution.cancel_script_task(first)?;
                NativeValue::Scalar(0)
            }
            PreparedTaskOperation::Spawn(output) => {
                let future = execution.scratch.refs[base + 1];
                let result = match execution.spawn_script_task([first, future], output)? {
                    Ok(root) => root,
                    Err(error) => {
                        let result = execution.native_fieldless(error as u16, Some(1))?;
                        // SAFETY: no collection since the Err allocation.
                        unsafe { execution.heap.root(result) }?
                    }
                };
                NativeValue::Ref(result)
            }
        };
        Ok(NativeOutput::Value(value))
    }

    /// The cancellation token for explicit provider-controlled operations.
    /// Use [`Self::check_cancel`] in Rust loops that may run indefinitely.
    pub fn cancel(&self) -> &'vm CancellationToken {
        self.execution.cancel
    }

    /// Check automatic execution cancellation without collecting or reentering.
    /// An already observed reentry failure remains sticky even when automatic
    /// cancellation checks are disabled.
    pub fn check_cancel(&self) -> Result<(), NativeFault> {
        self.execution.check_reentry_failure()?;
        self.execution.check_cancel().map_err(Into::into)
    }

    /// Explicitly observe the active token even without automatic execution polls.
    /// Observed cancellation ends the enclosing call even if the provider recovers.
    pub fn dynamic_check_cancel(&mut self) -> Result<(), NativeFault> {
        self.execution.with_reentry_result(|execution| {
            execution
                .cancel
                .check()
                .map_err(|_| Fault::Cancelled.into())
        })
    }

    /// Invoke a retained callback synchronously on this actor's active publication.
    /// End payload and actor-data borrows first. Ordinary traps can be handled;
    /// cancellation and terminal resource failures also end the enclosing call.
    pub fn call_callback<A: CallParameters, R: CallResult>(
        &mut self,
        callback: &CallbackRoot<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<R, NativeFault> {
        self.execution.with_reentry_result(|execution| {
            execution.check_cancel()?;
            invoke_callback(
                execution,
                callback,
                inputs,
                execution.cancel,
                Execution::reenter_callback,
            )
        })
    }

    /// Invoke a dynamic callback in this turn, keeping string results rooted.
    /// Terminal failures remain sticky even if the provider returns success.
    pub fn call_dynamic_callback(
        &mut self,
        callback: &DynamicValue,
        args: &[DynamicValue],
    ) -> Result<DynamicValue, NativeFault> {
        self.execution.with_reentry_result(|execution| {
            execution.check_cancel()?;
            callback::invoke(
                execution,
                callback,
                args,
                execution.cancel,
                Execution::reenter_callback,
            )
        })
    }

    /// Create a cold Future. Its first drive invokes `start` once with a
    /// detached producer and its cancellation token. Retiring an exclusive
    /// wait cancels the producer. String producers can serve independent inputs.
    /// If `start` unwinds before publication, the Future reports a Host failure.
    pub fn pending<T: PendingValue>(
        &mut self,
        start: impl FnOnce(Completion<T>, CancellationToken) + Send + 'static,
    ) -> Result<PendingNative<T::Carrier>, NativeFault> {
        self.try_pending::<T>(ProducerOwner::Host, move |completion, cancel| {
            start(completion, cancel);
            Ok(())
        })
    }

    pub(crate) fn try_pending<T: PendingValue>(
        &mut self,
        owner: ProducerOwner,
        start: impl FnOnce(Completion<T>, CancellationToken) -> Result<(), NativeFault> + Send + 'static,
    ) -> Result<PendingNative<T::Carrier>, NativeFault> {
        let types = Types::Linked(
            &self.execution.native_descriptors().record_schemas,
            self.execution.image.native_storage(),
        );
        let result = T::pending_type(types).ok_or(Fault::InvalidCompletion)?;
        let lease = T::NEEDS_LEASE.then(|| self.execution.native_descriptors().clone());
        let root = self.cold_future(owner, result, lease, move |endpoint, producer| {
            start(Completion::new(endpoint), producer).map_err(|error| match error {
                NativeFault::Host(error) => error,
                other => HostError::new(other.to_string()),
            })
        })?;
        Ok(PendingNative::new(root))
    }

    pub(crate) fn cold_future(
        &mut self,
        owner: ProducerOwner,
        result: Ty,
        lease: Option<Arc<Descriptors>>,
        start: impl FnOnce(Endpoint, CancellationToken) -> Result<(), HostError> + Send + 'static,
    ) -> Result<Root, NativeFault> {
        let upcoming = self.execution.heap.upcoming_future_bytes(0, 0)?;
        // SAFETY: the Native input banks and registered roots remain live.
        unsafe { self.execution.poll_heap(upcoming) }?;
        let producer = CancellationToken::default();
        let cancellation = producer.clone();
        let start = move |endpoint| start(endpoint, producer);
        let pending = PendingFuture::cold(owner, result, lease, cancellation, start);
        let heap = &mut self.execution.heap;
        let slot = heap.alloc_pending_future(pending)?;
        // SAFETY: the Future is fresh and no safepoint precedes rooting it.
        Ok(unsafe { heap.root(slot) }?)
    }

    pub(crate) fn signature(&self) -> &'call Signature {
        &self.linked.signature
    }

    pub(crate) fn scalar_at(&self, index: usize) -> u64 {
        self.execution.scratch.scalars[index]
    }

    /// Copy UTF-8 text into an actor-local lease under the active conversion limits.
    pub fn dynamic_string_new(&mut self, text: &str) -> Result<StringRoot, NativeFault> {
        self.execution.with_reentry_result(|execution| {
            let mut scope = Conversion::new(execution, execution.conversion_limits);
            Ok(StringRoot(reference(scope.encode_str(text, 0)?)?))
        })
    }

    /// Borrow a live string from this actor until the next mutable context access.
    pub fn dynamic_string(&self, root: &StringRoot) -> Result<&str, NativeFault> {
        self.execution.check_reentry_failure()?;
        Ok(root.borrow_on(self.execution.heap)?)
    }

    /// Read a checked String argument; the view borrows this context.
    pub fn string(&self, value: &NativeRef<'call, str>) -> Result<&str, NativeFault> {
        self.string_at(value.index())
    }

    pub(crate) fn string_at(&self, index: usize) -> Result<&str, NativeFault> {
        self.string_inputs().string_at(index)
    }

    pub(crate) fn string_inputs(&self) -> InputWindow<'_> {
        InputWindow {
            heap: self.execution.heap,
            refs: &self.execution.scratch.refs,
        }
    }

    /// The decoder branded this reference with its original parameter ordinal.
    fn argument_type<T>(&self, value: &NativeRef<'call, T>) -> Result<&Ty, NativeFault> {
        self.linked
            .signature
            .params
            .get(value.parameter())
            .ok_or_else(|| Fault::InvalidEntry.into())
    }

    pub(crate) fn root_argument<T>(
        &mut self,
        value: &NativeRef<'call, T>,
    ) -> Result<TypedRoot, NativeFault> {
        let ty = self.argument_type(value)?.clone();
        let slot = self.execution.scratch.refs[value.index()];
        if matches!(ty.kind(), TyKind::Function { .. }) {
            // SAFETY: the staged argument stays in the outgoing bank until return.
            let exec = &self.execution;
            unsafe { check_callback_retention(exec.heap, exec.host.as_ref(), slot, exec.cancel) }?;
        } else {
            self.execution.validate_host_export(slot, &ty)?;
        }

        // SAFETY: typed admission establishes the staged slot, which stays
        // live in the outer bank until this call finishes.
        let root = unsafe { self.execution.heap.root(slot) }?;
        Ok(TypedRoot { ty, root })
    }

    pub(crate) fn conversion(&mut self) -> Conversion<'_, 'vm> {
        Conversion::new(self.execution, self.execution.conversion_limits)
    }

    /// Convert an owned Rust structural value to this call's exact rooted result.
    pub fn encode_value<T: ValueReference + ValueEncode>(
        &mut self,
        value: T,
    ) -> Result<ManagedOutput<Converted<T>>, NativeFault> {
        let root = self
            .execution
            .encode_value(value, self.execution.conversion_limits)?;
        Ok(ManagedOutput::new(root))
    }

    /// Copy an admitted structural argument into independent Rust data.
    pub fn decode_value<T: ValueReference + ValueDecode>(
        &mut self,
        value: &NativeRef<'call, Managed<Converted<T>>>,
    ) -> Result<T, NativeFault> {
        let root = self.root_argument(value)?;
        Ok(self
            .execution
            .decode_value(root, self.execution.conversion_limits)?)
    }

    /// Inspect an owned record's retained Native identity during this call.
    pub fn read_native<T: NativeData + NativeIdentity, R>(
        &self,
        owner: &NativeRoot<T>,
        read: impl for<'payload> FnOnce(&'payload T) -> R,
    ) -> Result<R, NativeFault> {
        let tag = self
            .execution
            .image
            .native_storage()
            .tag::<T>(owner.root.ty())?;
        let payload = self.execution.heap.borrow_native(owner.root.root(), tag)?;
        Ok(read(payload))
    }

    /// Mutate the edge-free payload retained by an owned record during this call.
    pub fn edit_native<T: NativeData + NativeIdentity, R>(
        &mut self,
        owner: &NativeRoot<T>,
        edit: impl for<'payload> FnOnce(&'payload mut T) -> R,
    ) -> Result<R, NativeFault> {
        self.execution.check_reentry_failure()?;
        let tag = self
            .execution
            .image
            .native_storage()
            .tag::<T>(owner.root.ty())?;
        let payload = self
            .execution
            .heap
            .borrow_native_mut(owner.root.root(), tag)?;
        Ok(edit(payload))
    }

    /// Keep a managed argument live for returning it to the caller.
    pub fn return_reference<T: 'static>(
        &mut self,
        value: &NativeRef<'call, Managed<T>>,
    ) -> Result<ManagedOutput<T>, NativeFault> {
        let root = self.root_argument(value)?;
        Ok(ManagedOutput::new(root))
    }

    /// Allocate a payload under its exact installed Native storage registration.
    #[allow(
        private_bounds,
        reason = "external payloads use NativeData and NativeIdentity"
    )]
    pub fn alloc_payload<T: NativePayload + NativeIdentity>(
        &mut self,
        payload: T,
    ) -> Result<ManagedOutput<T>, NativeFault> {
        let (ty, tag) = self.execution.image.native_storage().allocation::<T>()?;
        let root = self.execution.alloc_payload_root(tag, payload)?;
        Ok(ManagedOutput::new(TypedRoot { ty, root }))
    }

    /// A view's carrier can occur in several modules. Allocate under the exact
    /// result declaration selected for this projection during installation.
    pub(crate) fn alloc_view<V: ViewPayload>(
        &mut self,
        ty: &Ty,
        value: V,
    ) -> Result<TypedRoot, NativeFault> {
        let tag = self.execution.image.native_storage().tag::<V>(ty)?;
        let root = self.execution.alloc_payload_root(tag, value)?;
        Ok(TypedRoot {
            ty: ty.clone(),
            root,
        })
    }

    /// Lend a managed argument with its exact registered Rust type. The loan
    /// borrows this context, so an allocating call cannot overlap it.
    #[allow(private_bounds, reason = "external payloads use NativeData")]
    pub fn borrow<T: NativePayload>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
    ) -> Result<&T, NativeFault> {
        let (slot, tag) = self.payload_argument(owner)?;
        // SAFETY: the branded argument is live in the current scratch window.
        // The context remains borrowed until the returned reference expires.
        Ok(unsafe { self.execution.heap.borrow_native_slot(slot, tag) }?)
    }

    pub(crate) fn borrow_mut<T: NativePayload>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
    ) -> Result<&mut T, NativeFault> {
        let (slot, tag) = self.payload_argument(owner)?;
        // SAFETY: the staged argument stays live, and the exclusive context
        // loan excludes collection, reentry and access through any alias.
        Ok(unsafe { self.execution.heap.borrow_native_slot_mut(slot, tag) }?)
    }

    /// Enter only after staging all arguments. `payload_argument` checks
    /// cancellation and resolves the current receiver, not a pre-conversion slot.
    pub(crate) fn with_native_inputs<T: NativeData, R>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        run: impl for<'a> FnOnce(&'a mut T, MethodStrings<'a>) -> Result<R, NativeFault>,
    ) -> Result<R, NativeFault> {
        let (slot, tag) = self.payload_argument(owner)?;
        if owner.parameter() != 0 {
            return Err(Fault::InvalidEntry.into());
        }
        let refs = self.execution.scratch.refs[owner.index()..]
            .get(1..self.linked.argument_counts[0])
            .ok_or(Fault::InvalidEntry)?;
        // SAFETY: the first parameter starts the linked reference bank. Only
        // its rooted arguments follow, and the context cannot reenter during run.
        unsafe {
            self.execution
                .heap
                .with_native_inputs(slot, tag, owner.index() + 1, refs, run)
        }?
    }

    fn payload_argument<T: NativePayload>(
        &self,
        owner: &NativeRef<'call, Managed<T>>,
    ) -> Result<(GcSlot, u16), NativeFault> {
        self.check_cancel()?;
        let Some(&Some(tag)) = self.linked.payload_tags.get(owner.parameter()) else {
            return Err(Fault::InvalidEntry.into());
        };
        // Resolve after any previous reentry. Only edge-free payloads may be
        // lent, so no Host graph can be retained through this borrow.
        Ok((self.execution.scratch.refs[owner.index()], tag))
    }

    /// Replace or clear an indexed traced field without lending the payload.
    /// The old edge stays rooted until this Native invocation exits, including
    /// across collection and nested calls. No raw slot leaves the edit.
    #[cfg(test)]
    pub(crate) fn with_traced_mut<T: NativePayload>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        index: usize,
        replacement: Option<&TypedRoot>,
    ) -> Result<(), NativeFault> {
        let owner = self.root_argument(owner)?;
        let tag = self.execution.image.native_storage().tag::<T>(owner.ty())?;
        let replacement = replacement.map(TypedRoot::root);
        self.displaced_edges
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        let old = self.execution.heap.with_scope(|scope| {
            scope.rooted_traced_mut::<T>(owner.root(), tag, index, replacement)
        })?;
        if let Some(old) = old {
            self.displaced_edges.push(old);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn call_selected(
        &mut self,
        slot: usize,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        let &(target, ref unit) = self
            .linked
            .selected
            .get(slot)
            .ok_or(Fault::InvalidCallable)?;
        match target {
            InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                self.execution.reenter_named(slot, arguments)
            }
            InterfaceTarget::Script(ClosureTarget::Exact(body)) => {
                self.execution.check_cancel()?;
                let retained = unit.as_ref().map(|owner| Selection {
                    body: BodyRef::new(owner, body),
                    descriptors: self.execution.image.code.descriptors.clone(),
                });
                self.execution.reenter_admitted(
                    (body, None),
                    retained,
                    None,
                    arguments,
                    ResultOwner::Rust,
                )
            }
            InterfaceTarget::Native(slot) => {
                Ok(self.execution.call_native_selected(slot, arguments)?)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn call_script<A, R>(
        &mut self,
        function: &NativeRef<'call, Script<A, R>>,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        let receiver = self.execution.scratch.refs[function.index()];
        // SAFETY: only the adapter for an exact script function parameter can
        // mint this token; the active outgoing bank keeps the callable live.
        unsafe { self.execution.reenter(receiver, arguments) }
    }
}

impl Execution<'_> {
    pub(super) fn alloc_payload_root<T: NativePayload>(
        &mut self,
        tag: u16,
        payload: T,
    ) -> Result<Root, NativeFault> {
        let upcoming = self.heap.upcoming_native_bytes::<T>();
        // SAFETY: live VM edges are in Scratch or registered roots, including
        // the children already encoded by an enclosing record conversion.
        unsafe { self.poll_heap(upcoming) }?;
        let slot = self.heap.alloc_native(tag, payload)?;
        // SAFETY: allocation does not collect and this is the fresh slot.
        Ok(unsafe { self.heap.root(slot) }?)
    }

    /// An admitted caller may still use a retained layout. A host entry has no caller.
    pub(super) fn native_descriptors(&self) -> &Arc<Descriptors> {
        self.scratch
            .frames
            .last()
            .map_or(&self.image.code.descriptors, |frame| {
                self.resolved(*frame).descriptors
            })
    }

    #[inline(never)]
    pub(super) fn call_native(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
        linked: &PreparedNativeCall,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let result = instruction.direct_result().expect("verified Native result");
        let handoff = CallHandoff::new(body, frame, [instruction.a(), instruction.b()]);
        self.call_linked_native(frame, result, linked, handoff)
            .map(drop)
    }

    #[inline]
    pub(super) fn call_linked_native(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        linked: &PreparedNativeCall,
        handoff: CallHandoff,
    ) -> Result<Reply, Fault> {
        self.call_linked_native_at(frame, result, linked, handoff, None)
    }

    #[inline]
    pub(super) fn call_linked_native_at(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        linked: &PreparedNativeCall,
        handoff: CallHandoff,
        guard_floor: Option<GuardFloor>,
    ) -> Result<Reply, Fault> {
        let bases = handoff.argument_bases();
        if frame.native_window()
            && let NativeInvoker::IntegerPair(contract) = linked.invoker
            && let Some(home) = self.body(frame).native_output(frame.pc)
        {
            #[cfg(feature = "jit-dump")]
            jit_metrics::record(|c| c.native_calls += 1);
            let ResultSlot::Ref(slot) = result else {
                return Err(Fault::InvalidEntry);
            };
            let words = numeric::pair(contract, &self.scratch.scalars[bases[1]..], &linked.result);
            self.finish_native(Some(handoff))?;
            let parts = Components::pair(words);
            self.commit_components(frame, slot, home, parts)?;
            return Ok(Reply::Components(parts));
        }
        self.invoke_native(
            linked,
            bases,
            Some(handoff),
            guard_floor,
            |execution, returned| execution.publish_native_return(frame, result, returned),
        )
    }

    fn publish_native_return(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<Reply, Fault> {
        if matches!(returned, Returned::Ref(_)) {
            self.check_cancel()?;
        }
        self.commit_result(frame, result, returned)
    }

    /// Both entrances supply an admitted argument window. A frame hands back
    /// its outgoing banks before allocation. A selected call owns a temporary
    /// scratch suffix through publication and retires it at the entrance.
    fn invoke_native<R>(
        &mut self,
        linked: &PreparedNativeCall,
        bases: [usize; 2],
        handoff: Option<CallHandoff>,
        guard_floor: Option<GuardFloor>,
        publish: impl FnOnce(&mut Self, Returned) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let cx = NativeCtx {
            execution: self,
            linked,
            #[cfg(test)]
            displaced_edges: Vec::new(),
        };
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.native_calls += 1);
        let output = match &linked.invoker {
            NativeInvoker::Scalar(operation) => {
                // SAFETY: the selected adapter owns both live argument windows.
                let result = unsafe {
                    operation.transfer(self.heap, &self.scratch.refs, &self.scratch.scalars, bases)
                };
                self.finish_native(handoff)?;
                return publish(self, Returned::Scalar(result?));
            }
            NativeInvoker::IntegerPair(contract) => {
                let args = &self.scratch.scalars[bases[1]..];
                let (value, bad) = contract.evaluate(args[0], args[1]);
                Ok(if contract.operation().checked() {
                    NativeOutput::Option((!bad).then_some(NativeValue::Scalar(value as u64)))
                } else {
                    NativeOutput::ScalarPair([value as u64, u64::from(bad)])
                })
            }
            NativeInvoker::Failure(message) => Err(NativeFault::Failed(message)),
            NativeInvoker::Plain(invoke) | NativeInvoker::StringSlice(invoke) => invoke(cx, bases),
            NativeInvoker::StringCompare => cx.string_at(bases[0]).and_then(|left| {
                let right = cx.string_at(bases[0] + 1)?;
                compare_utf8(left, right, || cx.check_cancel()).map(NativeOutput::Ordering)
            }),
            NativeInvoker::Bound(invoke) => invoke(cx, bases),
            NativeInvoker::SnapshotScalar(reader) => cx.check_cancel().and_then(|()| {
                let slot = cx.execution.scratch.refs[bases[0]];
                // SAFETY: the outgoing argument or selected call owns the live receiver.
                unsafe { reader.read(cx.execution.heap, slot, &linked.payload_tags) }
                    .map(|bits| NativeOutput::Value(NativeValue::Scalar(bits)))
            }),
            NativeInvoker::HostHandles(adapter) => adapter.invoke(cx, bases),
            NativeInvoker::HostText(sink) => cx.string_at(bases[0]).and_then(|text| {
                sink(text, cx.cancel())?;
                Ok(NativeOutput::Value(NativeValue::Scalar(0)))
            }),
            NativeInvoker::Array(array) => cx.array_operation(*array, bases),
            NativeInvoker::Buffer(buffer) => {
                // Sealed storage cannot reenter. A destructive move and the
                // caller's metadata stores must not be split by an exit poll.
                let result = self.buffer_operation(*buffer, bases);
                if let Some(handoff) = handoff {
                    handoff.restore(self.scratch, &self.image.code);
                }
                return publish(self, result?);
            }
            NativeInvoker::Guard(operation) => {
                let owner = self.scratch.refs[bases[0]];
                let result = match guard_floor {
                    Some(floor) => self.guard_at(owner, *operation, GuardOwner::Machine, floor),
                    None => self.guard_operation(owner, *operation),
                };
                self.finish_native(handoff)?;
                result?;
                return publish(self, Returned::Unit);
            }
            NativeInvoker::Task(operation) => cx.task_operation(operation, bases[0]),
        };
        self.finish_native(handoff)?;
        let returned =
            self.materialize_native_output(linked, output.map_err(NativeFault::into_fault)?)?;
        publish(self, returned)
    }

    fn finish_native(&mut self, handoff: Option<CallHandoff>) -> Result<(), Fault> {
        // Any returned alias already owns a provider root or a temporary
        // scope entry. Clear outgoing references even on trap or cancellation.
        if let Some(handoff) = handoff {
            handoff.restore(self.scratch, &self.image.code);
        }
        self.check_native_exit()
    }

    fn check_native_exit(&self) -> Result<(), Fault> {
        if let Some(error) = self.scratch.reentry_failure.as_ref() {
            return Err(Fault::NativeCallback(Arc::clone(error)));
        }
        // Post-call termination wins over a provider's error or result.
        self.check_cancel()
    }

    pub(super) fn call_native_selected(
        &mut self,
        slot: u32,
        arguments: &[Argument<'_>],
    ) -> Result<Value, Fault> {
        self.check_cancel()?;
        let image = self.image;
        let linked = image.native_call(slot);
        self.with_native_suffix(|execution| {
            let scratch = &mut execution.scratch;
            let bases = [scratch.refs.len(), scratch.scalars.len()];
            let [refs, scalars] = linked.argument_counts;
            let refs = bases[0].checked_add(refs).ok_or(Fault::StackOverflow)?;
            let scalars = bases[1].checked_add(scalars).ok_or(Fault::StackOverflow)?;
            scratch.reserve_chain(
                [refs, scalars],
                scratch.frames.len(),
                scratch.images.len(),
                execution.limits,
            )?;
            scratch.refs.resize(refs, GcSlot::NULL);
            scratch.scalars.expose(scalars);
            execution.write_arguments(&linked.signature.params, arguments, bases)?;
            execution.invoke_native(linked, bases, None, None, |execution, returned| {
                let slot = match returned {
                    Returned::Unit => return Ok(Value::Unit),
                    Returned::Scalar(bits) => return Ok(Value::Scalar(bits)),
                    Returned::Ref(slot) => slot,
                };
                execution.validate_host_export(slot, &linked.signature.result)?;

                // SAFETY: no collecting safepoint intervenes between
                // materialization and registration of this host root.
                let root = unsafe { execution.heap.root(slot) }?;
                Ok(Value::Ref(TypedRoot {
                    ty: linked.signature.result.clone(),
                    root,
                }))
            })
        })
    }

    // Keep direct carriers in the adapter's return path. Heap-backed
    // representation and boxing remain in the reference helper.
    #[inline(always)]
    fn materialize_native_output(
        &mut self,
        linked: &PreparedNativeCall,
        output: NativeOutput,
    ) -> Result<Returned, Fault> {
        Ok(match (&linked.result, output) {
            (PreparedNativeResult::Never, _) => {
                return Err(NativeFault::Failed("Never provider returned a value").into());
            }
            (PreparedNativeResult::Unit, NativeOutput::Value(NativeValue::Scalar(0))) => {
                Returned::Unit
            }
            (PreparedNativeResult::Scalar, NativeOutput::Value(NativeValue::Scalar(bits))) => {
                Returned::Scalar(bits)
            }
            (
                PreparedNativeResult::ScalarInterface {
                    receiver,
                    application,
                },
                NativeOutput::Value(NativeValue::Scalar(bits)),
            ) => {
                if !valid_scalar(receiver, bits) {
                    return Err(Fault::InvalidAggregateLayout);
                }
                Returned::Ref(
                    self.box_native_interface(*application, InterfaceReceiver::Scalar(bits))?,
                )
            }
            (PreparedNativeResult::Host, NativeOutput::Host(handle)) => {
                // The closed Host call validated this capability before
                // releasing its loans. No store operation intervenes.
                Returned::Ref(self.alloc_host_proxy(handle)?)
            }
            (PreparedNativeResult::Ref { encoding, vtable }, output) => {
                let slot = self.materialize_reference_output(encoding, output)?;
                if let Some(table) = vtable {
                    Returned::Ref(self.box_native_interface(*table, InterfaceReceiver::Ref(slot))?)
                } else {
                    Returned::Ref(slot)
                }
            }
            _ => unreachable!("link proved the adapter result carrier"),
        })
    }

    fn materialize_reference_output(
        &mut self,
        encoding: &PreparedRefResult,
        output: NativeOutput,
    ) -> Result<GcSlot, Fault> {
        Ok(match (encoding, output) {
            (PreparedRefResult::Ordering(layout), NativeOutput::Ordering(order)) => {
                if usize::BITS == 64 {
                    let (tag, bits) = layout.immediate(order);
                    self.enum_leaf(tag, bits, true)?
                } else {
                    self.native_fieldless(layout.tag(order), layout.wrapper)?
                }
            }
            (PreparedRefResult::Direct(_), NativeOutput::ScalarPair(words)) => {
                self.scalar_tuple(&words)?
            }
            (PreparedRefResult::Direct(expected), NativeOutput::Value(value)) => {
                self.materialize_native_ref(value, expected)?
            }
            (PreparedRefResult::Option(layout, expected), NativeOutput::Option(value)) => {
                self.native_option(*layout, expected, value)?
            }
            (
                PreparedRefResult::ScalarResult { error_variants },
                NativeOutput::ScalarResult(value),
            ) => self.native_scalar_result(value, *error_variants)?,
            _ => unreachable!("link proved the adapter reference carrier"),
        })
    }

    fn materialize_native_ref(
        &mut self,
        value: NativeValue,
        expected: &Ty,
    ) -> Result<GcSlot, Fault> {
        match value {
            NativeValue::Ref(root) => Ok(self.heap.root_slot(&root)?),
            NativeValue::Managed(root) => {
                if root.ty() != expected {
                    return Err(Fault::InvalidAggregateLayout);
                }
                Ok(self.heap.root_slot(root.root())?)
            }
            NativeValue::String(text) => self.copy_string(&text),
            NativeValue::FlatString(NativeString::Built(builder)) => {
                Ok(self.heap.finish_native_string(builder)?)
            }
            NativeValue::FlatString(NativeString::Static(text)) => Ok(text.slot()),
            NativeValue::Scalar(_) => unreachable!("link proved the reference bank"),
        }
    }

    fn native_option(
        &mut self,
        layout: NativeOptionLayout,
        expected: &Ty,
        value: Option<NativeValue>,
    ) -> Result<GcSlot, Fault> {
        self.check_cancel()?;
        match (value, layout.payload_bank) {
            (None, _) => self.native_option_leaf(layout, None),
            (Some(NativeValue::Scalar(bits)), SlotBank::Scalar) => {
                self.native_option_leaf(layout, Some(bits))
            }
            (Some(value), SlotBank::Ref) => self.native_option_ref(layout, |execution| {
                execution.materialize_native_ref(value, expected)
            }),
            _ => unreachable!("link proved the Option payload bank"),
        }
    }

    fn native_option_leaf(
        &mut self,
        layout: NativeOptionLayout,
        payload: Option<u64>,
    ) -> Result<GcSlot, Fault> {
        let tag = if payload.is_some() {
            layout.some
        } else {
            layout.none
        };
        self.enum_leaf(tag, payload, layout.storage == EnumStorage::Scalar)
    }

    fn native_option_ref(
        &mut self,
        layout: NativeOptionLayout,
        materialize: impl FnOnce(&mut Self) -> Result<GcSlot, Fault>,
    ) -> Result<GcSlot, Fault> {
        if layout.storage == EnumStorage::Scalar {
            return Err(Fault::InvalidAggregateLayout);
        }
        self.with_temp_roots(|execution| {
            let root = execution.heap.scoped_reserve(1)?;
            let payload = materialize(execution)?;
            // SAFETY: no collection between the fresh or retained value and
            // this registration. The scope spans the allocating Some wrapper.
            unsafe { execution.heap.scoped_set(root, payload) };

            if layout.storage.direct_tag() == Some(layout.some) {
                return Ok(payload);
            }
            if let Some(child) = layout.storage.nested_child(layout.some) {
                return GcSlot::nested_enum(layout.some, child, payload)
                    .ok_or(Fault::InvalidAggregateLayout);
            }
            execution.poll_tail([1, 0])?;
            // SAFETY: the payload is still rooted. Publication cannot collect.
            Ok(unsafe { execution.heap.alloc(layout.some, &[payload], &[]) }?)
        })
    }

    fn native_scalar_result(
        &mut self,
        value: Result<u64, u16>,
        error_variants: usize,
    ) -> Result<GcSlot, Fault> {
        if let Err(variant) = value
            && usize::from(variant) >= error_variants
        {
            return Err(
                NativeFault::Failed("scalar Result provider returned an undeclared error").into(),
            );
        }
        match value {
            Ok(bits) => {
                self.poll_tail([0, 1])?;
                // SAFETY: link checked the canonical Ok tag and scalar payload.
                Ok(unsafe { self.heap.alloc(0, &[], &[bits]) }?)
            }
            Err(variant) => self.native_fieldless(variant, Some(1)),
        }
    }

    // Ordering, scalar Result errors and Spawn errors are fieldless. No
    // caller can supply a retained value, Host handle or arbitrary edge.
    fn native_fieldless(&mut self, variant: u16, wrapper: Option<u16>) -> Result<GcSlot, Fault> {
        match wrapper {
            None => self.enum_leaf(variant, None, false),
            Some(outer) => self.wrapped_enum_leaf(outer, variant, None),
        }
    }

    // Share admission across the different sealed fill callbacks.
    #[inline(never)]
    fn admit_native_string(&mut self, len: usize) -> Result<NativeBuilder, Fault> {
        let len = u32::try_from(len).map_err(|_| Fault::StringTooLong)?;
        NativeBuilder::new_with_poll(len, |upcoming_bytes| {
            // SAFETY: active banks root all live edges. No input loan survives
            // this collection; the builder allocates only after admission.
            unsafe { self.poll_heap(upcoming_bytes) }
        })
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })
    }
}

impl NativeCtx<'_, '_> {
    /// Fill exactly the requested UTF-8 bytes in private inline storage or a
    /// block. The shared context excludes collection and reentry. Only result
    /// materialization after Native cleanup publishes and charges the leaf.
    pub(crate) fn build_string(
        &mut self,
        len: usize,
        fill: impl FnOnce(&Self, &mut NativeBuilder) -> Result<(), NativeFault>,
    ) -> Result<NativeString, NativeFault> {
        let mut builder = self.execution.admit_native_string(len)?;
        fill(self, &mut builder)?;
        self.check_cancel()?;
        Ok(NativeString::Built(builder))
    }
}
