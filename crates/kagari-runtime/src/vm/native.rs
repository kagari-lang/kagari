//! Execute a linked Native with short payload loans and reentrant bank coordinates.

mod array_access;
mod buffer;
pub(crate) mod enumeration;
pub(crate) mod guard;
pub(crate) mod host;
#[cfg(test)]
mod tests;
pub(crate) mod traced;

use std::{slice, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::layout::EnumStorage;
use kagari_bytecode::word::{ResultSlot, read::PreparedInstruction};
use kagari_exec::{abi::representation::SlotBank, numeric_exec::payload::operation::FloatType};
use kagari_types::ty::Ty;

#[cfg(test)]
use crate::{
    code::{ClosureTarget, interfaces::InterfaceTarget},
    native::binding::Script,
};

use crate::{
    api::{
        runtime::completion::{Completion, PendingValue},
        value::NativeRoot,
    },
    code::{CodeLease, NativeMemberEntry, PreparedFunc, aggregate::NativeOptionLayout},
    heap::{
        GcError, GcHeap, GcSlot, InterfaceReceiver,
        roots::Root,
        storage::{NativeString, ShortLiteral, StringBuilder, native::NativePayload},
    },
    host::HostError,
    native::{
        binding::{
            Managed, ManagedOutput, NativeFault, NativeInvoker, NativeOutput, NativeRef,
            NativeValue, PendingNative, PreparedNativeCall, PreparedNativeResult,
            PreparedRefResult, ScalarPrimitive,
        },
        managed::NativeIdentity,
        payload::NativeData,
        shared::collections::ViewPayload,
        task::PreparedTaskOperation,
    },
    scalar::Scalar,
    task::{PendingFuture, ProducerOwner},
};

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, Returned, TypedRoot, Value, Vm,
    backtrace::ErrorTrace,
    call::CallHandoff,
    driver::TaskOrigin,
    dto::{
        element::Types,
        types::{Conversion, Dto, DtoDecode, DtoEncode, DtoReference},
    },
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
        self.active
            .check_native_member(entry)
            .ok_or(Fault::InvalidEntry)?;
        Ok(self.with_execution([0, 0], cancel, |execution| {
            execution.call_native_selected(entry.slot, arguments)
        })?)
    }

    pub(crate) fn native_payload_tag<T: NativePayload>(&self, ty: &Ty) -> Result<u16, Fault> {
        self.active
            .native_storage()
            .tag::<T>(ty)
            .map_err(|error| Fault::Native(error.into()))
    }

    pub(crate) fn native_allocation<T: NativePayload + NativeIdentity>(
        &self,
    ) -> Result<(Ty, u16), Fault> {
        self.active
            .native_storage()
            .allocation::<T>()
            .map_err(|error| Fault::Native(error.into()))
    }
}

/// Read-only projection of the rooted argument window. The disjoint Host
/// store can lend a receiver while this view excludes collection and reentry.
#[derive(Clone, Copy)]
pub(crate) struct StringInputs<'a> {
    heap: &'a GcHeap,
    refs: &'a [GcSlot],
}

impl<'a> StringInputs<'a> {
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
                execution.check_parkable(&[first, second], false)?;
                let frame = *execution.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
                let lease = execution.frame_lease(frame);
                let origin = TaskOrigin {
                    image_id: lease.image_id(),
                    epoch: lease.epoch(),
                    callable: execution.body(frame).symbols.version.function.clone(),
                };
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
            &self.execution.native_lease().dto_schemas,
            self.execution.image.native_storage(),
        );
        let result = T::pending_type(types).ok_or(Fault::InvalidCompletion)?;
        let upcoming = self.execution.heap.upcoming_future_bytes(0, 0)?;
        // SAFETY: the Native input banks and registered roots remain live.
        unsafe { self.execution.poll_heap(upcoming) }?;
        let producer = CancellationToken::default();
        let cancellation = producer.clone();
        let start = move |endpoint| {
            start(Completion::new(endpoint), producer).map_err(|error| match error {
                NativeFault::Host(error) => error,
                other => HostError::new(other.to_string()),
            })
        };
        let lease = T::NEEDS_LEASE.then(|| self.execution.native_lease().clone());
        let pending = PendingFuture::cold(owner, result, lease, cancellation, start);
        let heap = &mut self.execution.heap;
        let slot = heap.alloc_pending_future(pending)?;
        // SAFETY: the Future is fresh and no safepoint precedes rooting it.
        Ok(PendingNative::new(unsafe { heap.root(slot) }?))
    }

    pub(crate) fn scalar_at(&self, index: usize) -> u64 {
        self.execution.scratch.scalars[index]
    }

    pub(crate) fn scalar_pair(&mut self, values: [u64; 2]) -> Result<Root, NativeFault> {
        self.execution.poll_tail([0, 2])?;
        let heap = &mut self.execution.heap;
        // SAFETY: this tuple has no reference edges. Allocation and rooting
        // do not collect between creating the tuple and rooting its result.
        Ok(unsafe {
            let slot = heap.alloc_tuple(&[], &values)?;
            heap.root(slot)?
        })
    }

    /// Read a checked String argument; the view borrows this context.
    pub fn string(&self, value: &NativeRef<'call, str>) -> Result<&str, NativeFault> {
        self.string_at(value.index())
    }

    pub(crate) fn string_at(&self, index: usize) -> Result<&str, NativeFault> {
        self.string_inputs().string_at(index)
    }

    pub(crate) fn string_inputs(&self) -> StringInputs<'_> {
        StringInputs {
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
        self.execution
            .check_parkable(slice::from_ref(&slot), false)?;
        // SAFETY: typed admission establishes the staged slot, which stays
        // live in the outer bank until this call finishes.
        let root = unsafe { self.execution.heap.root(slot) }?;
        Ok(TypedRoot { ty, root })
    }

    pub(crate) fn conversion(&mut self) -> Conversion<'_, 'vm> {
        Conversion::new(self.execution, self.execution.conversion_limits)
    }

    /// Convert an owned Rust structural value to this call's exact rooted result.
    pub fn encode_dto<T: DtoReference + DtoEncode>(
        &mut self,
        value: T,
    ) -> Result<ManagedOutput<Dto<T>>, NativeFault> {
        let root = self
            .execution
            .encode_dto(value, self.execution.conversion_limits)?;
        Ok(ManagedOutput::new(root))
    }

    /// Copy an admitted structural argument into independent Rust data.
    pub fn decode_dto<T: DtoReference + DtoDecode>(
        &mut self,
        value: &NativeRef<'call, Managed<Dto<T>>>,
    ) -> Result<T, NativeFault> {
        let root = self.root_argument(value)?;
        Ok(self
            .execution
            .decode_dto(root, self.execution.conversion_limits)?)
    }

    /// Inspect an owned DTO's retained Native identity during this call.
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

    /// Mutate the edge-free payload retained by an owned DTO during this call.
    pub fn edit_native<T: NativeData + NativeIdentity, R>(
        &mut self,
        owner: &NativeRoot<T>,
        edit: impl for<'payload> FnOnce(&'payload mut T) -> R,
    ) -> Result<R, NativeFault> {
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
        let replacement = if let Some(replacement) = replacement {
            let root = replacement.root();
            let slot = self.execution.heap.root_slot(root)?;
            self.execution
                .check_parkable(slice::from_ref(&slot), false)?;
            Some(root)
        } else {
            None
        };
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
        let target = *self
            .linked
            .selected
            .get(slot)
            .ok_or(Fault::InvalidCallable)?;
        match target {
            InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                self.execution.reenter_named(slot, arguments)
            }
            InterfaceTarget::Script(ClosureTarget::Exact(body)) => {
                self.execution.reenter_exact(body, arguments)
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
        // the children already encoded by an enclosing DTO conversion.
        unsafe { self.poll_heap(upcoming) }?;
        let slot = self.heap.alloc_native(tag, payload)?;
        // SAFETY: allocation does not collect and this is the fresh slot.
        Ok(unsafe { self.heap.root(slot) }?)
    }

    /// A bounded actor must perform ordinary allocation admission even for
    /// an empty string. The Native adapter and its JIT leaf share this rule.
    pub(super) fn shared_literal(&self, text: &str) -> Option<&'static ShortLiteral> {
        if self.limits.max_heap_bytes != usize::MAX {
            return None;
        }
        ShortLiteral::lookup(text)
    }

    /// An admitted caller may still use a retained layout. A host entry has no caller.
    pub(super) fn native_lease(&self) -> &Arc<CodeLease> {
        self.scratch
            .frames
            .last()
            .map_or(&self.image.code, |frame| self.frame_lease(*frame))
    }

    pub(super) fn call_native(
        &mut self,
        frame: CallFrame,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let result = instruction.direct_result().expect("verified Native result");
        let handoff = CallHandoff::new(body, frame, [instruction.a(), instruction.b()]);
        // The exact body supplies the bank coordinates. The current image
        // supplies an adapter admitted for that exact witness.
        let image = self.image;
        let linked = image.native_call(instruction.extension().function_target());
        self.call_linked_native(frame, result, linked, handoff)
    }

    #[inline]
    pub(super) fn call_linked_native(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        linked: &PreparedNativeCall,
        handoff: CallHandoff,
    ) -> Result<(), Fault> {
        self.invoke_native(
            linked,
            handoff.argument_bases(),
            Some(handoff),
            |execution, returned| execution.publish_native_return(frame, result, returned),
        )
    }

    /// Both entrances supply an admitted argument window. A frame hands back
    /// its outgoing banks before allocation. A selected call owns a temporary
    /// scratch suffix through publication and retires it at the entrance.
    fn invoke_native<R>(
        &mut self,
        linked: &PreparedNativeCall,
        bases: [usize; 2],
        handoff: Option<CallHandoff>,
        publish: impl FnOnce(&mut Self, Returned) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let cx = NativeCtx {
            execution: self,
            linked,
            #[cfg(test)]
            displaced_edges: Vec::new(),
        };
        let output = match &linked.invoker {
            NativeInvoker::Scalar(operation) => {
                let result = match operation {
                    ScalarPrimitive::StringLength => cx
                        .string_at(bases[0])
                        .map(|s| s.len() as u64)
                        .map_err(NativeFault::into_fault),
                    ScalarPrimitive::ArrayLength => cx
                        .array_length_at(bases[0])
                        .map_err(NativeFault::into_fault),
                    ScalarPrimitive::Read(_) => cx.scalar_array_index(bases),
                };
                self.finish_native(handoff)?;
                return publish(self, Returned::Scalar(result?));
            }
            NativeInvoker::Sqrt(width) => {
                let bits = cx.scalar_at(bases[1]);
                match width {
                    FloatType::F32 => f32::decode(bits).map(|value| value.sqrt().encode()),
                    FloatType::F64 => f64::decode(bits).map(|value| value.sqrt().encode()),
                }
                .map(|value| NativeOutput::Value(NativeValue::Scalar(value)))
                .ok_or(NativeFault::InvalidScalar)
            }
            NativeInvoker::Failure(message) => Err(NativeFault::Failed(message)),
            NativeInvoker::Plain(invoke) | NativeInvoker::StringSlice(invoke) => invoke(cx, bases),
            NativeInvoker::StringCompare => cx.string_at(bases[0]).and_then(|left| {
                let right = cx.string_at(bases[0] + 1)?;
                Ok(NativeOutput::Ordering(left.cmp(right)))
            }),
            NativeInvoker::Bound(invoke) => invoke(cx, bases),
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
                    handoff.restore(self.scratch);
                }
                return publish(self, result?);
            }
            NativeInvoker::Guard(operation) => {
                let owner = self.scratch.refs[bases[0]];
                let result = self.guard_operation(owner, *operation);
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

    fn publish_native_return(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        returned: Returned,
    ) -> Result<(), Fault> {
        match (result, returned) {
            (ResultSlot::Unit, Returned::Unit) => {}
            (ResultSlot::Scalar(dst), Returned::Scalar(bits)) => {
                self.scratch.scalars[frame.scalar_base as usize + dst as usize] = bits;
            }
            (_, Returned::Group(_)) => return Err(Fault::InvalidEntry),
            (ResultSlot::Ref(dst), Returned::Ref(slot)) => {
                self.scratch.refs[frame.ref_base as usize + dst as usize] = slot;
                // Publication is non-allocating; only check cancellation here.
                self.check_cancel()?;
            }
            _ => unreachable!("link proved the adapter result carrier"),
        }
        Ok(())
    }

    fn finish_native(&mut self, handoff: Option<CallHandoff>) -> Result<(), Fault> {
        // Any returned alias already owns a provider root or a temporary
        // scope entry. Clear outgoing references even on trap or cancellation.
        if let Some(handoff) = handoff {
            handoff.restore(self.scratch);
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
            execution.invoke_native(linked, bases, None, |execution, returned| {
                let slot = match returned {
                    Returned::Unit => return Ok(Value::Unit),
                    Returned::Scalar(bits) => return Ok(Value::Scalar(bits)),
                    Returned::Group(_) => return Err(Fault::InvalidEntry),
                    Returned::Ref(slot) => slot,
                };
                execution.check_parkable(slice::from_ref(&slot), false)?;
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
                self.native_fieldless(layout.tag(order), layout.wrapper)?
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
            NativeValue::String(text) => self.native_string(&text),
            NativeValue::FlatString(NativeString::Built(builder)) => {
                Ok(self.heap.finish_string(builder)?)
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
            execution.reject_host_storage(&[payload])?;
            if layout.storage.direct_tag() == Some(layout.some) {
                return Ok(payload);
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
        let Some(outer) = wrapper else {
            return self.enum_leaf(variant, None, false);
        };
        self.with_temp_roots(|execution| {
            let value = if let Some(value) = GcSlot::inline_enum(variant, None) {
                value
            } else {
                let root = execution.heap.scoped_reserve(1)?;
                execution.poll_tail([0, 0])?;
                let value = execution.heap.alloc_leaf(variant, &[])?;
                // SAFETY: protect the fresh variant before the wrapper poll.
                unsafe { execution.heap.scoped_set(root, value) };
                value
            };
            execution.poll_tail([1, 0])?;
            // SAFETY: the fieldless variant is inline or rooted. No GC
            // occurs before the caller publishes the checked one-edge box.
            Ok(unsafe { execution.heap.alloc_edge(outer, value) }?)
        })
    }

    // Caller-owned Rust text is an input, not actor scratch. Admit only its
    // managed copy; bundled text kernels instead fill the allocation directly.
    pub(super) fn native_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        let mut builder = self.admit_native_string(text.len())?;
        builder.push(text);
        Ok(self.heap.finish_string(builder)?)
    }

    fn admit_native_string(&mut self, len: usize) -> Result<StringBuilder, Fault> {
        let len = u32::try_from(len).map_err(|_| Fault::StringTooLong)?;
        StringBuilder::new_with_poll(len, |upcoming_bytes| {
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
    pub(crate) fn shared_string(&self, text: &str) -> Option<NativeString> {
        self.execution
            .shared_literal(text)
            .map(NativeString::Static)
    }

    /// Fill exactly `len` UTF-8 bytes in the final, unpublished allocation.
    /// The shared context permits fresh input loans but neither collection nor
    /// reentry. The sealed adapter transfers the owned block through outgoing
    /// cleanup. Only result materialization publishes it and charges the heap.
    /// An error drops the private allocation without a root or heap edge.
    pub(crate) fn build_string(
        &mut self,
        len: usize,
        fill: impl FnOnce(&Self, &mut StringBuilder) -> Result<(), NativeFault>,
    ) -> Result<NativeString, NativeFault> {
        let mut builder = self.execution.admit_native_string(len)?;
        fill(self, &mut builder)?;
        self.check_cancel()?;
        Ok(NativeString::Built(builder))
    }
}
