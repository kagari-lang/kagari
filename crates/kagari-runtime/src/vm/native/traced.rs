//! Call-local operations on registered traced Native storage.

pub(crate) mod typed;

#[cfg(test)]
use std::sync::Arc;

use kagari_types::ty::Ty;

#[cfg(test)]
use crate::vm::{Argument, Value};

use crate::{
    heap::{GcError, roots::Root, storage::native::NativePayload},
    native::binding::{Managed, ManagedOutput, NativeFault, NativeRef, ReferenceType},
    vm::{Fault, TypedRoot},
};

use super::NativeCtx;

impl<'call> NativeCtx<'call, '_> {
    /// Install a fresh payload with empty indexed fields and populate them with
    /// admitted same-actor edges. The result is published only after all edits.
    pub(crate) fn alloc_traced<T: NativePayload + ReferenceType, const N: usize>(
        &mut self,
        payload: T,
        fields: [&TypedRoot; N],
    ) -> Result<ManagedOutput<T>, NativeFault> {
        for field in fields {
            let slot = self.execution.heap.root_slot(field.root())?;
            self.execution.check_parkable(&[slot], false)?;
        }
        let ty = T::ty();
        let (tag, expected) = self.execution.image.native_storage().registered::<T>(&ty)?;
        if let Some(expected) = expected
            && !matches!(fields.as_slice(), [child] if child.ty() == expected)
        {
            return Err(Fault::InvalidAggregateLayout.into());
        }
        let root = self.execution.alloc_payload_root(tag, payload)?;
        let heap = &mut self.execution.heap;
        heap.with_scope(|scope| {
            for (index, field) in fields.into_iter().enumerate() {
                scope.with_traced_mut::<T>(&root, tag, index, Some(field.root()))?;
            }
            Ok::<_, GcError>(())
        })?;
        Ok(ManagedOutput::new(TypedRoot { ty, root }))
    }

    pub(crate) fn root_traced<T: NativePayload + ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<T>>,
        index: usize,
    ) -> Result<(Root, Option<Ty>), NativeFault> {
        let owner = self.root_argument(owner)?;
        let (tag, expected) = self
            .execution
            .image
            .native_storage()
            .registered::<T>(owner.ty())?;
        let root = self
            .execution
            .heap
            .with_scope(|scope| scope.root_traced::<T>(owner.root(), tag, index))?;
        Ok((root, expected.cloned()))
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
