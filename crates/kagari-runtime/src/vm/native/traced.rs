//! Call-local operations on registered traced Native storage.

pub(crate) mod typed;

#[cfg(test)]
use std::sync::Arc;

#[cfg(test)]
use crate::{
    native::binding::Script,
    vm::{Argument, Value},
};

use crate::{
    heap::{GcError, roots::Root, storage::native::NativePayload},
    native::binding::{Managed, ManagedOutput, NativeFault, NativeRef, ReferenceType},
    vm::TypedRoot,
};

use super::NativeCtx;

impl<'call> NativeCtx<'call, '_> {
    #[cfg(test)]
    pub(crate) fn root_script<A, R>(
        &mut self,
        function: &NativeRef<'call, Script<A, R>>,
    ) -> Result<Root, NativeFault> {
        let slot = self.execution.scratch.refs[function.index()];
        // SAFETY: the checked argument bank still protects the callable.
        Ok(unsafe { self.execution.heap.root(slot) }?)
    }

    /// Install a fresh payload with empty indexed fields and populate them with
    /// admitted same-actor edges. The result is published only after all edits.
    pub(crate) fn alloc_traced<T: NativePayload + ReferenceType, const N: usize>(
        &mut self,
        payload: T,
        fields: [&Root; N],
    ) -> Result<ManagedOutput<T>, NativeFault> {
        for field in fields {
            let slot = self.execution.heap.root_slot(field)?;
            self.execution.check_parkable(&[slot], false)?;
        }
        let ty = T::ty();
        let tag = self.execution.image.native_storage().tag::<T>(&ty)?;
        let root = self.alloc_payload_root(tag, payload)?;
        let heap = &mut self.execution.heap;
        heap.with_scope(|scope| {
            for (index, field) in fields.into_iter().enumerate() {
                scope.with_traced_mut::<T>(&root, tag, index, Some(field))?;
            }
            Ok::<_, GcError>(())
        })?;
        Ok(ManagedOutput::new(TypedRoot { ty, root }).expect("the exact Native payload type"))
    }

    pub(crate) fn root_traced<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        index: usize,
    ) -> Result<Root, NativeFault> {
        let owner = self.root_argument(owner)?;
        let tag = self.execution.image.native_storage().tag::<T>(owner.ty())?;
        Ok(self
            .execution
            .heap
            .with_scope(|scope| scope.root_traced::<T>(owner.root(), tag, index))?)
    }

    /// Invoke an installed callback that remains rooted during this call.
    ///
    /// # Safety
    /// The owner adapter must have checked this edge's exact callable type
    /// before storing it, and must pass compatible arguments.
    #[cfg(test)]
    pub(crate) unsafe fn call_traced_script(
        &mut self,
        function: &Root,
        arguments: &[Argument<'_>],
    ) -> Result<Value, NativeFault> {
        let slot = self.execution.heap.root_slot(function)?;
        // SAFETY: a checked same-actor root protects the callable through
        // scratch growth and nested collection, independently of payload loans.
        unsafe { self.execution.reenter(slot, arguments) }
            .map_err(|error| NativeFault::Execution(Arc::new(error)))
    }
}
