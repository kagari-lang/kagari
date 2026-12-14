//! A fixed traced field whose Rust marker determines its exact script type.

use std::marker::PhantomData;

use crate::{
    heap::storage::native::{NativeEdge, NativeEdges, NativePayload},
    native::binding::{
        Managed, ManagedOutput, NativeFault, NativeRef, ReferenceType, storage::StorageType,
    },
    native::managed::{ManagedType, NativeTarget},
    vm::{Fault, TypedRoot, native::NativeCtx},
};
use kagari_types::ty::Ty;

/// An installed opaque Native object with one checked, GC-traced reference field.
///
/// The owner describes the exact Native declaration and type arguments. The
/// child describes the exact script reference accepted and returned by the
/// Native callback. The storage belongs to the actor and holds one traced edge.
pub struct TracedNative<Owner, Child> {
    field: NativeEdge,
    types: PhantomData<fn() -> (Owner, Child)>,
}

impl<Owner: ManagedType, Child: 'static> ManagedType for TracedNative<Owner, Child> {
    const TARGET: NativeTarget = Owner::TARGET;

    fn type_arguments() -> Vec<Ty> {
        Owner::type_arguments()
    }
}

// SAFETY: this payload owns exactly one NativeEdge. Its field accessor
// projects only that edge, and no other code can borrow or move it.
unsafe impl<Owner: ManagedType, Child: ReferenceType> NativePayload for TracedNative<Owner, Child> {
    const EDGES: Option<NativeEdges<Self>> = Some(NativeEdges {
        trace: |payload, visit| visit(&payload.field),
        field: |payload, index| (index == 0).then_some(&mut payload.field),
    });
}

impl<Owner: ManagedType, Child: ReferenceType> StorageType for TracedNative<Owner, Child> {
    fn fixed_field_type() -> Option<Ty> {
        Some(Child::ty())
    }
}

#[allow(
    private_bounds,
    reason = "exact public reference carriers implement the sealed internal marker"
)]
impl<'call> NativeCtx<'call, '_> {
    /// Allocate an installed one-field Native object holding this exact argument.
    /// A non-parkable argument is rejected before the payload is published.
    pub fn alloc_traced_field<Owner: ManagedType, Child: ReferenceType>(
        &mut self,
        child: &NativeRef<'call, Managed<Child>>,
    ) -> Result<ManagedOutput<TracedNative<Owner, Child>>, NativeFault> {
        let child = self.root_argument(child)?;
        self.alloc_traced(
            TracedNative {
                field: NativeEdge::EMPTY,
                types: PhantomData,
            },
            [&child],
        )
    }

    /// Return the original child reference from the exact installed payload.
    /// The call protects the child independently of its traced owner.
    pub fn return_traced_field<Owner: ManagedType, Child: ReferenceType>(
        &mut self,
        owner: &NativeRef<'call, Managed<TracedNative<Owner, Child>>>,
    ) -> Result<ManagedOutput<Child>, NativeFault> {
        let (root, ty) = self.root_traced(owner, 0)?;
        let ty = ty.ok_or(Fault::InvalidAggregateLayout)?;
        Ok(ManagedOutput::new(TypedRoot { ty, root }))
    }
}
