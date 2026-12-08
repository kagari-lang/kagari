//! Typed reflection on actor-owned values, without executing accessors.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind};

use crate::kernel::{
    api::{
        program::StructFunc,
        value::{Parameters, ValueType},
    },
    code::reflection::ReflectedStruct,
    vm::{ExecutionError, Fault, TypedRoot, Value, aggregate::ReflectionAccessError},
};

use super::Runtime;

/// A live actor lease with the exact public struct layout checked at binding.
/// Neither a raw heap slot nor a type name can construct this capability.
pub struct StructRoot {
    root: TypedRoot,
    layout: Arc<ReflectedStruct>,
}

/// An actor lease on a verified array or tuple, without access to its storage.
/// Its exact element types come from the rooted value, not the caller.
pub struct IndexedRoot(TypedRoot);

impl IndexedRoot {
    pub(super) fn from_root(root: &TypedRoot) -> Option<Self> {
        matches!(root.ty().kind(), TyKind::Array(_) | TyKind::Tuple(_)).then(|| {
            Self(TypedRoot {
                ty: root.ty().clone(),
                root: root.root().clone(),
            })
        })
    }
}

/// Supported managed roots whose canonical type can be inspected by their actor.
pub trait ReflectedRoot: sealed::Root {}

impl<T: sealed::Root> ReflectedRoot for T {}

impl Runtime {
    pub fn call_struct<A: Parameters>(
        &mut self,
        function: &StructFunc<A>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<StructRoot, ExecutionError> {
        if !self.vm.owns_struct_layout(&function.layout) {
            return Err(Fault::InvalidEntry.into());
        }
        let args = A::encode(inputs);
        let value = self.with_execution_cancel(cancel, |vm, cancel| {
            vm.run_named(&function.entry, args.as_ref(), cancel)
        })?;
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidAggregateLayout.into());
        };
        self.vm.check_struct_root(&function.layout, &root)?;
        Ok(StructRoot {
            root,
            layout: function.layout.clone(),
        })
    }

    /// Return a supported root's canonical exact type after validating its actor.
    pub fn reflect_type_of<'a>(
        &self,
        value: &'a impl ReflectedRoot,
    ) -> Result<&'a Ty, ExecutionError> {
        value.checked_type(self)
    }

    /// Root a public array or tuple field independently of its parent struct.
    pub fn reflect_indexed_field(
        &mut self,
        receiver: &StructRoot,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<IndexedRoot, ReflectionAccessError> {
        self.vm
            .reflect_indexed_field(&receiver.layout, &receiver.root, name, cancel)
            .map(IndexedRoot)
    }

    /// Read an array or tuple element with its exact declared type. Indices
    /// are nonnegative and bounds are checked before accessing the storage bank.
    pub fn reflect_get_index<T: ValueType>(
        &mut self,
        receiver: &IndexedRoot,
        index: u64,
        cancel: &CancellationToken,
    ) -> Result<T, ReflectionAccessError> {
        let value = self
            .vm
            .reflect_get_index(&receiver.0, index, &T::ty(), cancel)?;
        Ok(T::read(&value))
    }

    /// Replace an exact-typed element. Arrays return a lease on the mutated
    /// array; tuples return a new tuple and leave the original untouched.
    pub fn reflect_set_index<T: ValueType>(
        &mut self,
        receiver: &IndexedRoot,
        index: u64,
        value: T::Input<'_>,
        cancel: &CancellationToken,
    ) -> Result<IndexedRoot, ReflectionAccessError> {
        self.vm
            .reflect_set_index(&receiver.0, index, (&T::ty(), T::argument(value)), cancel)
            .map(IndexedRoot)
    }

    /// Read a declared public field of exactly `T`. Managed results get their
    /// own actor root; the caller does not need to keep the receiver alive.
    pub fn reflect_get_field<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<T, ReflectionAccessError> {
        let value =
            self.vm
                .reflect_get_field(&receiver.layout, &receiver.root, name, &T::ty(), cancel)?;
        Ok(T::read(&value))
    }

    /// Replace an exact public `var` field without invoking script. A rejected
    /// replacement leaves the receiver and all its aliases unchanged.
    pub fn reflect_set_field<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        name: &str,
        value: T::Input<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), ReflectionAccessError> {
        self.vm.reflect_set_field(
            &receiver.layout,
            &receiver.root,
            name,
            (&T::ty(), T::argument(value)),
            cancel,
        )
    }
}

mod sealed {
    use kagari_types::ty::Ty;

    use crate::kernel::{
        api::value::{FutureRoot, StringRoot, ValueType},
        vm::{ExecutionError, Fault, TypedRoot},
    };

    use super::{IndexedRoot, Runtime, StructRoot};

    pub trait Root {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError>;
    }

    impl Root for StructRoot {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError> {
            runtime.vm.check_struct_root(&self.layout, &self.root)?;
            Ok(self.root.ty())
        }
    }

    impl Root for IndexedRoot {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError> {
            heap_root_type(runtime, &self.0)
        }
    }

    impl Root for StringRoot {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError> {
            heap_root_type(runtime, &self.0)
        }
    }

    impl<T: ValueType> Root for FutureRoot<T> {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError> {
            heap_root_type(runtime, &self.root)
        }
    }

    fn heap_root_type<'a>(
        runtime: &Runtime,
        root: &'a TypedRoot,
    ) -> Result<&'a Ty, ExecutionError> {
        runtime
            .vm
            .heap
            .root_slot(root.root())
            .map_err(Fault::from)?;
        Ok(root.ty())
    }
}
