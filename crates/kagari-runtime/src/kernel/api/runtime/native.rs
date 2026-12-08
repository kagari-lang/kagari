use kagari_base::cancellation::CancellationToken;

use crate::{
    kernel::{
        api::{
            program::native_members::{NativeAssociatedFunction, NativeMethod},
            value::{NativeRoot, Parameter, Parameters, ValueType},
        },
        vm::{Argument, ExecutionError, Fault, TypedRoot, poll_heap},
    },
    native::{managed::ManagedType, payload::data::NativeData},
};

use super::Runtime;

impl Runtime {
    /// Call an exact retained Native method on this actor's managed receiver.
    pub fn call_native_method<T: ManagedType, A: Parameters, R: ValueType>(
        &mut self,
        receiver: &NativeRoot<T>,
        method: &NativeMethod<T, A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let tail = A::encode(inputs);
        let tail = tail.as_ref();
        let mut arguments = Vec::new();
        arguments
            .try_reserve_exact(tail.len() + 1)
            .map_err(|_| Fault::AllocationFailure)?;
        arguments.push(Argument::Ref(&receiver.root));
        arguments.extend_from_slice(tail);
        let value = self.with_execution_cancel(cancel, |vm, cancel| {
            vm.run_native_member(method.entry, &arguments, cancel)
        })?;
        Ok(R::read(&value))
    }

    /// Call an exact retained associated Native member.
    pub fn call_native_associated<A: Parameters, R: ValueType>(
        &mut self,
        function: &NativeAssociatedFunction<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let arguments = A::encode(inputs);
        let value = self.with_execution_cancel(cancel, |vm, cancel| {
            vm.run_native_member(function.entry, arguments.as_ref(), cancel)
        })?;
        Ok(R::read(&value))
    }

    /// Allocate and root a Rust payload under its exact installed declaration.
    pub fn root_native<T: NativeData + ManagedType>(
        &mut self,
        payload: T,
        cancel: &CancellationToken,
    ) -> Result<NativeRoot<T>, ExecutionError> {
        let ty = NativeRoot::<T>::ty();
        let tag = self.vm.native_payload_tag::<T>(&ty)?;
        let heap = &mut self.vm.heap;
        let upcoming = heap.upcoming_native_bytes::<T>();
        // SAFETY: exclusive ingress has no running frames. Each parked frame
        // edge is already registered as a root.
        unsafe { poll_heap(heap, &[], cancel, upcoming) }?;
        let slot = heap.alloc_native(tag, payload).map_err(Fault::from)?;
        // SAFETY: no collection can intervene between the allocation and rooting.
        let root = unsafe { heap.root(slot) }.map_err(Fault::from)?;
        Ok(NativeRoot::new(TypedRoot { ty, root }))
    }

    /// Read a root's edge-free payload during one Rust call.
    pub fn read_native<T: NativeData + ManagedType, R>(
        &self,
        value: &NativeRoot<T>,
        read: impl for<'payload> FnOnce(&'payload T) -> R,
    ) -> Result<R, ExecutionError> {
        let tag = self.vm.native_payload_tag::<T>(value.root.ty())?;
        let payload = self
            .vm
            .heap
            .borrow_native(value.root.root(), tag)
            .map_err(Fault::from)?;
        Ok(read(payload))
    }

    /// Mutate a rooted edge-free payload. Aliases observe the completed edit.
    pub fn edit_native<T: NativeData + ManagedType, R>(
        &mut self,
        value: &NativeRoot<T>,
        edit: impl for<'payload> FnOnce(&'payload mut T) -> R,
    ) -> Result<R, ExecutionError> {
        let tag = self.vm.native_payload_tag::<T>(value.root.ty())?;
        let payload = self
            .vm
            .heap
            .borrow_native_mut(value.root.root(), tag)
            .map_err(Fault::from)?;
        Ok(edit(payload))
    }
}
