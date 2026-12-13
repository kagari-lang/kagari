//! Execute a linked Native with short payload loans and reentrant bank coordinates.

mod array_access;
pub(crate) mod enumeration;
pub(crate) mod generic;
pub(crate) mod host;
#[cfg(test)]
mod tests;
pub(crate) mod traced;

use std::{slice, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::SlotBank,
    word::{ResultSlot, read::PreparedInstruction},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[cfg(test)]
use crate::native::binding::Script;

use crate::native::{managed::ManagedType, payload::NativeData};
use crate::{
    api::{
        runtime::{ScalarCompletion, StringCompletion},
        value::{NativeRoot, StringRoot},
    },
    code::{ClosureTarget, CodeLease, NativeMemberEntry, aggregate::NativeOptionLayout},
    heap::{
        GcError, GcSlot,
        roots::Root,
        storage::{StringBuilder, native::NativePayload},
    },
    native::{
        array::{ArrayOperation, PreparedArray},
        binding::{
            Managed, ManagedOutput, NativeFault, NativeInvoker, NativeOutput, NativeRef,
            NativeValue, PendingNative, PreparedCallback, PreparedNativeCall, PreparedNativeResult,
            PreparedRefResult, ReferenceType,
        },
        reduction::PreparedReduction,
        task::PreparedTaskOperation,
    },
    scalar::Scalar,
    task::{Completion, PendingFuture},
};

use super::{
    Argument, CallFrame, EntryArguments, Execution, ExecutionError, Fault, Returned, TypedRoot,
    Value, Vm,
    backtrace::ErrorTrace,
    call::CallHandoff,
    driver::TaskOrigin,
    dto::types::{Dto, DtoDecode, DtoEncode, DtoReference},
    numeric::scalar_fault,
    poll_heap,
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
            execution.call_native_selected(entry.slot, EntryArguments::Ingress(arguments))
        })?)
    }

    pub(crate) fn native_payload_tag<T: NativePayload>(&self, ty: &Ty) -> Result<u16, Fault> {
        self.active
            .native_storage()
            .tag::<T>(ty)
            .map_err(|error| Fault::Native(error.into()))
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
                unsafe { poll_heap(execution.heap, &execution.scratch.refs, upcoming) }?;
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
                        let result = execution.alloc_enum_error(error as u16)?;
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
    /// Use [`Self::check_cancel`] for automatic checks in long Rust loops.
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

    /// Create a cold `Future<String>`. Its first drive invokes `start` once
    /// with a detached producer, which can complete inline or on another thread.
    /// Dropping an unstarted Future drops the callback without invoking it.
    pub fn pending_string(
        &mut self,
        start: impl FnOnce(StringCompletion) + Send + 'static,
    ) -> Result<PendingNative<StringRoot>, NativeFault> {
        self.pending(Ty::builtin(BuiltinType::String), None, move |endpoint| {
            start(StringCompletion::new(endpoint))
        })
    }

    /// Create a cold scalar Future. The first drive starts its producer once.
    /// The producer's token is cancelled if its unresolved wait is retired.
    pub fn pending_scalar<T: Scalar>(
        &mut self,
        start: impl FnOnce(ScalarCompletion<T>, CancellationToken) + Send + 'static,
    ) -> Result<PendingNative<T>, NativeFault> {
        let cancellation = CancellationToken::default();
        let producer = cancellation.clone();
        self.pending(Ty::builtin(T::TYPE), Some(cancellation), move |endpoint| {
            start(ScalarCompletion::new(endpoint), producer)
        })
    }

    fn pending<T>(
        &mut self,
        result: Ty,
        cancellation: Option<CancellationToken>,
        start: impl FnOnce(Completion) + Send + 'static,
    ) -> Result<PendingNative<T>, NativeFault> {
        let upcoming = self.execution.heap.upcoming_future_bytes(0, 0)?;
        // SAFETY: the Native input banks and registered roots remain live.
        unsafe { poll_heap(self.execution.heap, &self.execution.scratch.refs, upcoming) }?;
        let pending = PendingFuture::cold(result, cancellation, start);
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
        let value = self.execution.scratch.refs[index];
        // SAFETY: this invocation's checked String argument remains in a live
        // outgoing slot, and the shared borrow of the context excludes GC.
        Ok(unsafe { self.execution.heap.string(value) }?)
    }

    pub(crate) fn scalar_array_index(&self, [refs, scalars]: [usize; 2]) -> Result<u64, Fault> {
        let array = self.execution.scratch.refs[refs];
        let index = u32::try_from(self.execution.scratch.scalars[scalars])
            .map_err(|_| Fault::ArrayIndexOutOfBounds)? as usize;
        // SAFETY: the installed array adapter proved the carrier and the
        // argument is still rooted in the live outgoing slot.
        let elements = unsafe { self.execution.heap.scalars(array) }
            .map_err(|error| Fault::Native(error.into()))?;
        elements
            .get(index)
            .copied()
            .ok_or(Fault::ArrayIndexOutOfBounds)
    }

    pub(crate) fn array_operation(
        mut self,
        prepared: PreparedArray,
        [refs, scalars]: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        if matches!(prepared.operation, ArrayOperation::Equal) {
            let arrays = [
                self.execution.scratch.refs[refs],
                self.execution.scratch.refs[refs + 1],
            ];
            let equal = self.equal_arrays(arrays, prepared.bank)?;
            return Ok(NativeOutput::Value(NativeValue::Scalar(u64::from(equal))));
        }
        let operation = prepared.operation;
        if matches!(operation, ArrayOperation::Index) && prepared.bank == SlotBank::Scalar {
            return self
                .scalar_array_index([refs, scalars])
                .map(|bits| NativeOutput::Value(NativeValue::Scalar(bits)))
                .map_err(NativeFault::from);
        }
        let execution = self.execution;
        let array = execution.scratch.refs[refs];
        let index = if matches!(operation, ArrayOperation::Index) {
            u32::try_from(execution.scratch.scalars[scalars])
                .map_err(|_| Fault::ArrayIndexOutOfBounds)? as usize
        } else {
            0
        };
        // SAFETY: the prepared carrier proves the array and its bank. Its
        // argument slot stays live, and no safepoint runs while borrowing it.
        let value = match prepared.bank {
            SlotBank::Scalar => {
                let elements = unsafe { execution.heap.scalars(array) }?;
                NativeValue::Scalar(match operation {
                    ArrayOperation::Length => elements.len() as u64,
                    ArrayOperation::IsEmpty => u64::from(elements.is_empty()),
                    ArrayOperation::Index => unreachable!("handled scalar index"),
                    ArrayOperation::Equal => unreachable!("equal arrays have a selected callback"),
                })
            }
            SlotBank::Ref => {
                let elements = unsafe { execution.heap.refs(array) }?;
                match operation {
                    ArrayOperation::Length => NativeValue::Scalar(elements.len() as u64),
                    ArrayOperation::IsEmpty => NativeValue::Scalar(u64::from(elements.is_empty())),
                    ArrayOperation::Index => {
                        let element = *elements.get(index).ok_or(Fault::ArrayIndexOutOfBounds)?;
                        // SAFETY: the borrowed array kept this edge live until
                        // rooting. The temporary root spans only outgoing-window
                        // restore, not any public retention or suspension.
                        NativeValue::Ref(unsafe { execution.heap.root(element) }?)
                    }
                    ArrayOperation::Equal => unreachable!("equal arrays have a selected callback"),
                }
            }
        };
        Ok(NativeOutput::Value(value))
    }

    fn equal_arrays(&mut self, [left, right]: [GcSlot; 2], bank: SlotBank) -> Result<bool, Fault> {
        let heap = &self.execution.heap;
        // SAFETY: the exact linked signature proves both arrays and their element
        // bank. The live outgoing slots keep both arrays rooted across reentry.
        let (left_len, right_len) = unsafe {
            match bank {
                SlotBank::Ref => (heap.refs(left)?.len(), heap.refs(right)?.len()),
                SlotBank::Scalar => (heap.scalars(left)?.len(), heap.scalars(right)?.len()),
            }
        };
        if left_len != right_len {
            return Ok(false);
        }
        for index in 0..left_len {
            self.execution.check_cancel()?;
            let heap = &self.execution.heap;
            // SAFETY: array lengths cannot change. Read each element afresh:
            // a previous callback can mutate either array. The next entry copies
            // both slots before its first safepoint, with no live heap borrow.
            let equal = match bank {
                SlotBank::Ref => {
                    let refs = unsafe { [heap.refs(left)?[index], heap.refs(right)?[index]] };
                    self.invoke_bound(0, &refs, &[])?
                }
                SlotBank::Scalar => {
                    let scalars =
                        unsafe { [heap.scalars(left)?[index], heap.scalars(right)?[index]] };
                    self.invoke_bound(0, &[], &scalars)?
                }
            };
            match equal {
                Value::Scalar(0) => return Ok(false),
                Value::Scalar(1) => {}
                _ => unreachable!("array equality linked an exact Bool result"),
            }
        }
        Ok(true)
    }

    pub(crate) fn reduce(
        mut self,
        prepared: PreparedReduction,
        [ref_base, scalar_base]: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        let cursor = match prepared.source {
            SlotBank::Ref => {
                let source = self.execution.scratch.refs[ref_base];
                self.invoke_bound(0, &[source], &[])?
            }
            SlotBank::Scalar => {
                let source = self.execution.scratch.scalars[scalar_base];
                self.invoke_bound(0, &[], &[source])?
            }
        };
        let Value::Ref(cursor) = cursor else {
            unreachable!("linked Iterator result is a reference");
        };
        let receiver = self.execution.heap.root_slot(cursor.root())?;
        let mut accumulator = prepared.initial;
        loop {
            self.execution.check_cancel()?;
            let Value::Ref(step) = self.invoke_bound(1, &[receiver], &[])? else {
                unreachable!("linked next returns an Option reference");
            };
            let heap = &self.execution.heap;
            let slot = heap.root_slot(step.root())?;
            // SAFETY: the call holds the exact Option root until the scalar
            // payload has been copied. No loan survives the next invocation.
            let tag = unsafe { heap.layout_tag(slot) }?;
            if tag == prepared.next.none {
                return Ok(NativeOutput::Value(NativeValue::Scalar(accumulator)));
            }
            if tag != prepared.next.some {
                return Err(Fault::InvalidAggregateLayout.into());
            }
            let mut scalar = 0;
            let [item] = unsafe { heap.value_scalars(slot, &mut scalar) }? else {
                return Err(Fault::InvalidAggregateLayout.into());
            };
            accumulator = prepared
                .operation
                .evaluate(accumulator, *item)
                .map_err(scalar_fault)?;
        }
    }

    /// The decoder branded this reference with its original parameter ordinal.
    fn argument_type<T: ReferenceType>(
        &self,
        value: &NativeRef<'call, Managed<T>>,
    ) -> Result<&Ty, NativeFault> {
        self.linked
            .signature
            .params
            .get(value.parameter())
            .ok_or_else(|| Fault::InvalidEntry.into())
    }

    pub(crate) fn root_argument<T: ReferenceType>(
        &mut self,
        value: &NativeRef<'call, Managed<T>>,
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

    /// Convert an owned Rust structural value to this call's exact rooted result.
    pub fn encode_dto<T: DtoReference + DtoEncode>(
        &mut self,
        value: T,
    ) -> Result<ManagedOutput<Dto<T>>, NativeFault> {
        let root = self.execution.encode_dto(value, Default::default())?;
        Ok(ManagedOutput::new(root).expect("the exact encoded DTO type"))
    }

    /// Copy an admitted structural argument into independent Rust data.
    pub fn decode_dto<T: DtoReference + DtoDecode>(
        &mut self,
        value: &NativeRef<'call, Managed<Dto<T>>>,
    ) -> Result<T, NativeFault> {
        let root = self.root_argument(value)?;
        Ok(self.execution.decode_dto(root, Default::default())?)
    }

    /// Inspect an owned DTO's retained Native identity during this call.
    pub fn read_native<T: NativeData + ManagedType, R>(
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
    pub fn edit_native<T: NativeData + ManagedType, R>(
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
    #[allow(private_bounds, reason = "external payload identities use ManagedType")]
    pub fn return_reference<T: ReferenceType>(
        &mut self,
        value: &NativeRef<'call, Managed<T>>,
    ) -> Result<ManagedOutput<T>, NativeFault> {
        let root = self.root_argument(value)?;
        Ok(ManagedOutput::new(root).expect("the exact typed Native argument"))
    }

    /// Allocate a payload under its exact installed Native storage registration.
    #[allow(
        private_bounds,
        reason = "external payloads use NativeData and ManagedType"
    )]
    pub fn alloc_payload<T: NativePayload + ReferenceType>(
        &mut self,
        payload: T,
    ) -> Result<ManagedOutput<T>, NativeFault> {
        let ty = T::ty();
        let tag = self.execution.image.native_storage().tag::<T>(&ty)?;
        let root = self.alloc_payload_root(tag, payload)?;
        Ok(ManagedOutput::new(TypedRoot { ty, root }).expect("the exact Native payload type"))
    }

    fn alloc_payload_root<T: NativePayload>(
        &mut self,
        tag: u16,
        payload: T,
    ) -> Result<Root, NativeFault> {
        let execution = &mut self.execution;
        let heap = &mut execution.heap;
        let upcoming = heap.upcoming_native_bytes::<T>();
        // SAFETY: the outgoing Native arguments and all other live VM edges
        // are still in Scratch or protected by a registered root.
        unsafe { poll_heap(heap, &execution.scratch.refs, upcoming) }?;
        let slot = heap.alloc_native(tag, payload)?;
        // SAFETY: allocation does not collect and this is the fresh slot.
        Ok(unsafe { heap.root(slot) }?)
    }

    /// Lend a managed argument with its exact registered Rust type. The loan
    /// borrows this context, so an allocating call cannot overlap it.
    #[allow(
        private_bounds,
        reason = "external payloads use NativeData and ManagedType"
    )]
    pub fn borrow<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
    ) -> Result<&T, NativeFault> {
        let (slot, tag) = self.payload_argument(owner)?;
        // SAFETY: the branded argument is live in the current scratch window.
        // The context remains borrowed until the returned reference expires.
        Ok(unsafe { self.execution.heap.borrow_native_slot(slot, tag) }?)
    }

    pub(crate) fn borrow_mut<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
    ) -> Result<&mut T, NativeFault> {
        let (slot, tag) = self.payload_argument(owner)?;
        // SAFETY: the staged argument stays live, and the exclusive context
        // loan excludes collection, reentry and access through any alias.
        Ok(unsafe { self.execution.heap.borrow_native_slot_mut(slot, tag) }?)
    }

    fn payload_argument<T: NativePayload + ReferenceType>(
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
    pub(crate) fn with_traced_mut<T: NativePayload + ReferenceType>(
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
        self.invoke_selected(slot, EntryArguments::Ingress(arguments))
    }

    fn invoke_bound(
        &mut self,
        slot: usize,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<Value, Fault> {
        self.invoke_selected(slot, EntryArguments::Selected { refs, scalars })
            .map_err(|error| Fault::NativeCallback(Arc::new(error)))
    }

    fn invoke_selected(
        &mut self,
        slot: usize,
        arguments: EntryArguments<'_>,
    ) -> Result<Value, ExecutionError> {
        let target = *self
            .linked
            .selected
            .get(slot)
            .ok_or(Fault::InvalidCallable)?;
        match target {
            PreparedCallback::Script(ClosureTarget::Named(slot)) => {
                self.execution.reenter_named(slot, arguments)
            }
            PreparedCallback::Script(ClosureTarget::Exact(body)) => {
                self.execution.reenter_exact(body, arguments)
            }
            PreparedCallback::Native(slot) => {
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
        instruction: PreparedInstruction,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let result = instruction.direct_result().expect("verified Native result");
        let handoff = self.call_handoff(frame, [instruction.a(), instruction.b()]);
        // The exact body supplies the bank coordinates. The current image
        // supplies an adapter admitted for that exact witness.
        let image = self.image;
        let linked = image.native_call(instruction.extension().function_target());
        self.call_linked_native(frame, result, linked, handoff)
    }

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
            NativeInvoker::Generic(prepared) => {
                return self.with_temp_roots(|execution| {
                    execution.invoke_generic(linked, prepared, bases, handoff, publish)
                });
            }
            NativeInvoker::Borrowed(plan) => {
                return self.invoke_borrowed(plan, bases, handoff, publish);
            }
            NativeInvoker::Scalar(invoke) => {
                let result = invoke(&cx, bases);
                self.finish_native(handoff)?;
                return publish(self, Returned::Scalar(result?));
            }
            NativeInvoker::Plain(invoke) => invoke(cx, bases),
            NativeInvoker::Bound(invoke) => invoke(cx, bases),
            NativeInvoker::HostHandles(adapter) => adapter.invoke(cx, bases),
            NativeInvoker::HostText(sink) => cx.string_at(bases[0]).and_then(|text| {
                sink(text, cx.cancel())?;
                Ok(NativeOutput::Value(NativeValue::Scalar(0)))
            }),
            NativeInvoker::Array(array) => cx.array_operation(*array, bases),
            NativeInvoker::Reduction(reduction) => cx.reduce(*reduction, bases),
            NativeInvoker::Task(operation) => cx.task_operation(operation, bases[0]),
        };
        self.finish_native(handoff)?;
        let returned =
            self.materialize_native_output(linked, &output.map_err(NativeFault::into_fault)?)?;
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
        arguments: EntryArguments<'_>,
    ) -> Result<Value, Fault> {
        self.call_native_selected_with(slot, arguments, |execution, linked, returned| {
            let slot = match returned {
                Returned::Unit => return Ok(Value::Unit),
                Returned::Scalar(bits) => return Ok(Value::Scalar(bits)),
                Returned::Ref(slot) => slot,
            };
            execution.check_parkable(slice::from_ref(&slot), false)?;
            // SAFETY: the materialized result is still live. No collecting
            // safepoint intervenes between materialization and this host root.
            let root = unsafe { execution.heap.root(slot) }?;
            Ok(Value::Ref(TypedRoot {
                ty: linked.signature.result.clone(),
                root,
            }))
        })
    }

    fn call_native_selected_with<R>(
        &mut self,
        slot: u32,
        arguments: EntryArguments<'_>,
        publish: impl FnOnce(&mut Self, &PreparedNativeCall, Returned) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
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
            scratch.scalars.resize(scalars, 0);
            execution.write_arguments(&linked.signature.params, arguments, bases)?;
            execution.invoke_native(linked, bases, None, |execution, returned| {
                publish(execution, linked, returned)
            })
        })
    }

    fn materialize_native_output(
        &mut self,
        linked: &PreparedNativeCall,
        output: &NativeOutput,
    ) -> Result<Returned, Fault> {
        Ok(match (linked.result, output) {
            (PreparedNativeResult::Never, _) => {
                return Err(NativeFault::Failed("Never provider returned a value").into());
            }
            (PreparedNativeResult::Unit, NativeOutput::Value(NativeValue::Scalar(0))) => {
                Returned::Unit
            }
            (PreparedNativeResult::Scalar, NativeOutput::Value(NativeValue::Scalar(bits))) => {
                Returned::Scalar(*bits)
            }
            (PreparedNativeResult::Host, NativeOutput::Host(handle)) => {
                // The closed Host call validated this capability before
                // releasing its loans. No store operation intervenes.
                Returned::Ref(self.alloc_host_proxy(*handle)?)
            }
            (PreparedNativeResult::Ref { encoding, vtable }, output) => {
                let slot = match (encoding, output) {
                    (PreparedRefResult::Direct, NativeOutput::Value(value)) => {
                        self.materialize_native_ref(value)?
                    }
                    (PreparedRefResult::Option(layout), NativeOutput::Option(value)) => {
                        self.native_option(layout, value.as_ref())?
                    }
                    (
                        PreparedRefResult::ScalarResult { error_variants },
                        NativeOutput::ScalarResult(value),
                    ) => self.native_scalar_result(*value, error_variants)?,
                    _ => unreachable!("link proved the adapter reference carrier"),
                };
                if let Some(table) = vtable {
                    Returned::Ref(self.box_native_interface(table, slot)?)
                } else {
                    Returned::Ref(slot)
                }
            }
            _ => unreachable!("link proved the adapter result carrier"),
        })
    }

    fn materialize_native_ref(&mut self, value: &NativeValue) -> Result<GcSlot, Fault> {
        match value {
            NativeValue::Ref(root) => Ok(self.heap.root_slot(root)?),
            NativeValue::String(text) => self.native_string(text),
            NativeValue::Scalar(_) => unreachable!("link proved the reference bank"),
        }
    }

    fn native_option(
        &mut self,
        layout: NativeOptionLayout,
        value: Option<&NativeValue>,
    ) -> Result<GcSlot, Fault> {
        self.check_cancel()?;
        match (value, layout.payload_bank) {
            (None, _) => self.native_option_leaf(layout, None),
            (Some(NativeValue::Scalar(bits)), SlotBank::Scalar) => {
                self.native_option_leaf(layout, Some(*bits))
            }
            (Some(value), SlotBank::Ref) => self.with_temp_roots(|execution| {
                let payload = execution.heap.scoped_reserve(1)?;
                let slot = execution.materialize_native_ref(value)?;
                // SAFETY: the fresh String or retained provider value stays
                // live until this non-collecting scoped registration.
                unsafe { execution.heap.scoped_set(payload, slot) };
                execution.native_option_ref(layout, slot)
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
        self.enum_leaf(tag, payload, layout.inline)
    }

    fn native_option_ref(
        &mut self,
        layout: NativeOptionLayout,
        payload: GcSlot,
    ) -> Result<GcSlot, Fault> {
        if layout.inline {
            return Err(Fault::InvalidAggregateLayout);
        }
        self.reject_host_storage(&[payload])?;
        self.poll_tail([1, 0])?;
        // SAFETY: both result codecs keep the payload rooted across the poll.
        // No collection intervenes before the caller publishes the Option.
        Ok(unsafe { self.heap.alloc(layout.some, &[payload], &[]) }?)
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
            Err(variant) => self.alloc_enum_error(variant),
        }
    }

    fn alloc_enum_error(&mut self, variant: u16) -> Result<GcSlot, Fault> {
        self.with_temp_roots(|execution| {
            // Scalar Result and Spawn both prove every error variant fieldless.
            // The enclosing Result still has a reference-bank Err field.
            let error = if cfg!(target_pointer_width = "64") {
                GcSlot::inline_enum(variant, None).ok_or(Fault::InvalidAggregateLayout)?
            } else {
                let payload = execution.heap.scoped_reserve(1)?;
                execution.poll_tail([0, 0])?;
                let error = execution.heap.alloc_leaf(variant, &[])?;
                // SAFETY: protect the fresh error before the Err allocation poll.
                unsafe { execution.heap.scoped_set(payload, error) };
                error
            };
            execution.poll_tail([1, 0])?;
            // SAFETY: link checked tag 1 and the error is inline or rooted.
            // No GC occurs before the caller publishes the returned Result.
            Ok(unsafe { execution.heap.alloc(1, &[error], &[]) }?)
        })
    }

    pub(super) fn native_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        let len = u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)?;
        let mut builder = StringBuilder::new_with_poll(len, |upcoming_bytes| {
            // SAFETY: the active bank roots every live frame edge. The Rust
            // String and pending builder are owned, not aliases into the heap.
            unsafe { poll_heap(self.heap, &self.scratch.refs, upcoming_bytes) }
        })
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })?;
        let mut offset = 0;
        while offset < text.len() {
            self.check_cancel()?;
            let end = text.floor_char_boundary(offset.saturating_add(4096).min(text.len()));
            builder.push(&text[offset..end]);
            offset = end;
        }
        Ok(self.heap.finish_string(builder)?)
    }
}
