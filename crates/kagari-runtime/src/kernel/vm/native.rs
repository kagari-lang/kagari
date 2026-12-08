//! Execute a linked Native with short payload loans and reentrant bank coordinates.

use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    program::SlotBank,
    word::{ResultSlot, read::InstructionWords},
};
use kagari_types::ty::TyKind;

use crate::kernel::{
    code::{ClosureTarget, aggregate::NativeOptionLayout},
    heap::{
        GcError, GcSlot,
        roots::Root,
        storage::{StringBuilder, native::NativePayload},
    },
    native::binding::{
        Managed, ManagedOutput, NativeFault, NativeOutput, NativeRef, NativeValue,
        PreparedCallback, PreparedNativeCall, PreparedNativeResult, ReferenceType, Script,
    },
};

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, Returned, TypedRoot, Value,
    call::CallHandoff, poll_heap,
};

pub(in crate::kernel) struct NativeCtx<'call, 'vm> {
    execution: &'call mut Execution<'vm>,
    selected: &'call [PreparedCallback],
    displaced_edges: Vec<Root>,
}

impl<'call, 'vm> NativeCtx<'call, 'vm> {
    pub(in crate::kernel) fn cancel(&self) -> &'vm CancellationToken {
        self.execution.cancel
    }

    pub(in crate::kernel) fn scalar_at(&self, index: usize) -> u64 {
        self.execution.scratch.scalars[index]
    }

    pub(in crate::kernel) fn string(
        &self,
        value: &NativeRef<'call, str>,
    ) -> Result<&str, NativeFault> {
        let value = self.execution.scratch.refs[value.index()];
        // SAFETY: this invocation's checked String argument remains in a live
        // outgoing slot, and the shared borrow of the context excludes GC.
        Ok(unsafe { self.execution.heap.string(value) }?)
    }

    pub(in crate::kernel) fn root_argument<T: ReferenceType>(
        &mut self,
        value: &NativeRef<'call, Managed<T>>,
    ) -> Result<TypedRoot, NativeFault> {
        let slot = self.execution.scratch.refs[value.index()];
        self.execution
            .check_parkable(slice::from_ref(&slot), false)?;
        // SAFETY: typed admission establishes the staged slot, which stays
        // live in the outer bank until this call finishes.
        let root = unsafe { self.execution.heap.root(slot) }?;
        Ok(TypedRoot { ty: T::ty(), root })
    }

    pub(in crate::kernel) fn return_reference<T: ReferenceType>(
        &mut self,
        value: &NativeRef<'call, Managed<T>>,
    ) -> Result<ManagedOutput<T>, NativeFault> {
        let root = self.root_argument(value)?;
        Ok(ManagedOutput::new(root).expect("the exact typed Native argument"))
    }

    pub(in crate::kernel) fn alloc_payload<T: NativePayload + ReferenceType>(
        &mut self,
        tag: u16,
        payload: T,
    ) -> Result<ManagedOutput<T>, NativeFault> {
        let ty = T::ty();
        if !matches!(ty.kind(), TyKind::NativeObject(_)) {
            return Err(NativeFault::Failed(
                "Native payload requires a nominal Native type",
            ));
        }
        self.execution.poll()?;
        let heap = &mut self.execution.heap;
        let slot = heap.alloc_native(tag, payload)?;
        // SAFETY: allocation does not collect and this is the fresh slot.
        let root = unsafe { heap.root(slot) }?;
        Ok(ManagedOutput::new(TypedRoot { ty, root }).expect("the exact Native payload type"))
    }

    pub(in crate::kernel) fn borrow<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        tag: u16,
    ) -> Result<&T, NativeFault> {
        let owner = self.root_argument(owner)?;
        Ok(self.execution.heap.borrow_native(owner.root(), tag)?)
    }

    pub(in crate::kernel) fn borrow_mut<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        tag: u16,
    ) -> Result<&mut T, NativeFault> {
        let owner = self.root_argument(owner)?;
        Ok(self.execution.heap.borrow_native_mut(owner.root(), tag)?)
    }

    /// Replace or clear an indexed traced field without lending the payload.
    /// The old edge stays rooted until this Native invocation exits, including
    /// across collection and nested calls. No raw slot leaves the edit.
    pub(in crate::kernel) fn with_traced_mut<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        tag: u16,
        index: usize,
        replacement: Option<&TypedRoot>,
    ) -> Result<(), NativeFault> {
        let owner = self.root_argument(owner)?;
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

    pub(in crate::kernel) fn call_selected(
        &mut self,
        slot: usize,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        let target = *self.selected.get(slot).ok_or(Fault::InvalidCallable)?;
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

    pub(in crate::kernel) fn call_script<A, R>(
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
    pub(super) fn call_native(
        &mut self,
        frame: CallFrame,
        instruction: InstructionWords,
    ) -> Result<(), Fault> {
        self.poll()?;
        let lanes = instruction.lanes;
        let ext = instruction.extension();
        let result = ext.direct_result(lanes).expect("verified Native result");
        let handoff = self.call_handoff(frame, [lanes.a(), lanes.b()]);
        // The exact body supplies the bank coordinates. The current image
        // supplies an adapter admitted for that exact witness.
        let image = self.image;
        let linked = image.native_call(ext.function_target());
        self.call_linked_native(frame, result, linked, handoff)
    }

    pub(super) fn call_linked_native(
        &mut self,
        frame: CallFrame,
        result: ResultSlot,
        linked: &PreparedNativeCall,
        handoff: CallHandoff,
    ) -> Result<(), Fault> {
        let output = self.invoke_linked(linked, handoff.argument_bases());
        handoff.restore(self.scratch);
        let output = output?;
        let returned = self.materialize_native_output(linked.result, &output)?;
        match (result, returned) {
            (ResultSlot::Unit, Returned::Unit) => {}
            (ResultSlot::Scalar(dst), Returned::Scalar(bits)) => {
                self.scratch.scalars[frame.scalar_base as usize + dst as usize] = bits;
            }
            (ResultSlot::Ref(dst), Returned::Ref(slot)) => {
                self.scratch.refs[frame.ref_base as usize + dst as usize] = slot;
                // The destination protects the complete result before collection.
                self.poll()?;
            }
            _ => unreachable!("link proved the adapter result carrier"),
        }
        Ok(())
    }

    fn invoke_linked(
        &mut self,
        linked: &PreparedNativeCall,
        bases: [usize; 2],
    ) -> Result<NativeOutput, Fault> {
        let output = linked.invoker.invoke(
            NativeCtx {
                execution: self,
                selected: &linked.selected,
                displaced_edges: Vec::new(),
            },
            bases,
        );
        // Post-call termination wins over a provider's error or result.
        self.cancel.check().map_err(|_| Fault::Cancelled)?;
        output.map_err(|fault| match fault {
            NativeFault::Execution(fault) => *fault,
            error => error.into(),
        })
    }

    fn call_native_selected(
        &mut self,
        slot: u32,
        arguments: &[Argument<'_>],
    ) -> Result<Value, Fault> {
        self.poll()?;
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
            let output = execution.invoke_linked(linked, bases)?;
            let slot = match execution.materialize_native_output(linked.result, &output)? {
                Returned::Unit => return Ok(Value::Unit),
                Returned::Scalar(bits) => return Ok(Value::Scalar(bits)),
                Returned::Ref(slot) => slot,
            };
            execution.check_parkable(slice::from_ref(&slot), false)?;
            // SAFETY: this is a just-allocated object or the provider's
            // returned value, and no collecting safepoint intervenes before rooting.
            let root = unsafe { execution.heap.root(slot) }?;
            Ok(Value::Ref(TypedRoot {
                ty: linked.signature.result.clone(),
                root,
            }))
        })
    }

    fn materialize_native_output(
        &mut self,
        result: PreparedNativeResult,
        output: &NativeOutput,
    ) -> Result<Returned, Fault> {
        Ok(match (result, output) {
            (PreparedNativeResult::Unit, NativeOutput::Value(NativeValue::Scalar(0))) => {
                Returned::Unit
            }
            (PreparedNativeResult::Scalar, NativeOutput::Value(NativeValue::Scalar(bits))) => {
                Returned::Scalar(*bits)
            }
            (PreparedNativeResult::Ref { option, vtable }, output) => {
                let slot = match (option, output) {
                    (None, NativeOutput::Value(value)) => self.materialize_native_ref(value)?,
                    (Some(layout), NativeOutput::Option(value)) => {
                        self.native_option(layout, value.as_ref())?
                    }
                    _ => unreachable!("link proved the adapter reference carrier"),
                };
                // Interface boxing cannot collect before the caller publishes the result.
                Returned::Ref(match vtable {
                    Some(table) => self.box_interface(table, slot)?,
                    None => slot,
                })
            }
            _ => unreachable!("link proved the adapter result carrier"),
        })
    }

    fn materialize_native_ref(&mut self, value: &NativeValue) -> Result<GcSlot, Fault> {
        match value {
            NativeValue::Ref(root) => Ok(self.heap.root_slot(root.root())?),
            NativeValue::String(text) => self.native_string(text),
            NativeValue::Scalar(_) => unreachable!("link proved the reference bank"),
        }
    }

    fn native_option(
        &mut self,
        layout: NativeOptionLayout,
        value: Option<&NativeValue>,
    ) -> Result<GcSlot, Fault> {
        // A provider's managed payload is rooted in `value`; the restored
        // argument window need not retain it. Poll before forming any raw tail.
        self.poll()?;
        let (tag, scalars): (u16, &[_]) = match (value, layout.payload_bank) {
            (None, _) => (layout.none, &[]),
            (Some(NativeValue::Scalar(bits)), SlotBank::Scalar) => {
                (layout.some, slice::from_ref(bits))
            }
            (Some(value), SlotBank::Ref) => {
                let slot = self.materialize_native_ref(value)?;
                // SAFETY: the slot is rooted or a fresh String allocation.
                // Nothing collects before this tail is allocated and published.
                self.reject_host_storage(slice::from_ref(&slot))?;
                return Ok(unsafe { self.heap.alloc(layout.some, slice::from_ref(&slot), &[]) }?);
            }
            _ => unreachable!("link proved the Option payload bank"),
        };
        // SAFETY: there are no reference edges, and the caller publishes the
        // initialized result before a collecting safepoint.
        Ok(unsafe { self.heap.alloc(tag, &[], scalars) }?)
    }

    fn native_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        let len = u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)?;
        let mut builder = StringBuilder::new_with_poll(len, |upcoming_bytes| {
            // SAFETY: the active bank roots every live frame edge. The Rust
            // String and pending builder are owned, not aliases into the heap.
            unsafe { poll_heap(self.heap, &self.scratch.refs, self.cancel, upcoming_bytes) }
        })
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })?;
        let mut offset = 0;
        while offset < text.len() {
            self.poll()?;
            let end = text.floor_char_boundary(offset.saturating_add(4096).min(text.len()));
            builder.push(&text[offset..end]);
            offset = end;
        }
        Ok(self.heap.finish_string(builder)?)
    }
}
