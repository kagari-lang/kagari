//! Typed reflection on actor-owned values, without executing accessors.

#[cfg(test)]
mod tests;

use std::{marker::PhantomData, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind};
use thiserror::Error;

use crate::{
    api::{
        program::{
            StructFunc,
            inherent::{AsyncStructMethod, StructMethod},
            interface::{AsyncInterfaceMethod, InterfaceFunc, InterfaceMethod},
        },
        value::{ArrayRoot, FutureRoot, Parameters, ValueType},
    },
    code::reflection::{FieldSelection, ReflectedStruct, TypeMetadataError},
    vm::{ExecutionError, Fault, TypedRoot, Value, Vm, aggregate::ReflectionAccessError},
};

use super::{
    Runtime, Task,
    conversion::{CallParameters, CallResult},
    dynamic::{StringOutput, ValType, Value as DynamicValue},
};

/// A live actor lease with the exact public struct layout checked at binding.
/// Cloning shares the lease, including its allocation generation, not a copy of the object.
/// Neither a raw heap slot nor a type name can construct this capability.
#[derive(Clone)]
pub struct StructRoot {
    root: TypedRoot,
    layout: Arc<ReflectedStruct>,
    generation: u64,
}

/// A typed public field of one applied struct allocation generation.
/// The binding retains field coordinates and type proof without retaining an object or image.
pub struct StructField<T> {
    layout: Arc<ReflectedStruct>,
    generation: u64,
    index: usize,
    mapping: PhantomData<fn() -> T>,
}

impl<T> Clone for StructField<T> {
    fn clone(&self) -> Self {
        Self {
            layout: self.layout.clone(),
            generation: self.generation,
            index: self.index,
            mapping: PhantomData,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum StructFieldBindError {
    #[error(transparent)]
    Type(#[from] TypeMetadataError),

    #[error("no declared public field with that name")]
    Missing,

    #[error("field does not match the requested exact type")]
    Signature,
}

impl StructRoot {
    pub(super) fn new(
        vm: &Vm,
        layout: &Arc<ReflectedStruct>,
        root: TypedRoot,
    ) -> Result<Self, Fault> {
        let generation = vm.struct_generation(layout, &root)?;
        Ok(Self {
            root,
            generation,
            layout: layout.clone(),
        })
    }

    pub(super) fn ty(&self) -> &Ty {
        self.root.ty()
    }

    pub(super) fn checked_root(&self, vm: &Vm) -> Result<&TypedRoot, Fault> {
        if vm.struct_generation(&self.layout, &self.root)? != self.generation {
            return Err(Fault::StaleImage);
        }
        Ok(&self.root)
    }

    /// Bind a public field to the actual allocation generation of this root.
    pub fn bind_field<T: ValueType>(
        &self,
        name: &str,
    ) -> Result<StructField<T>, StructFieldBindError> {
        StructField::bind(self.layout.clone(), self.generation, name)
    }
}

impl<T: ValueType> StructField<T> {
    pub(in crate::api) fn bind(
        layout: Arc<ReflectedStruct>,
        generation: u64,
        name: &str,
    ) -> Result<Self, StructFieldBindError> {
        let index = layout
            .field_index(name)
            .ok_or(StructFieldBindError::Missing)?;
        let field = layout
            .field(FieldSelection::Bound(index))
            .expect("checked field index");
        if field.ty != T::ty() {
            return Err(StructFieldBindError::Signature);
        }
        Ok(Self {
            layout,
            generation,
            index,
            mapping: PhantomData,
        })
    }

    /// Whether the installed declaration permits writes to this field.
    pub fn is_mutable(&self) -> bool {
        self.layout
            .field(FieldSelection::Bound(self.index))
            .expect("checked field index")
            .mutable
    }

    fn selection(
        &self,
        receiver: &StructRoot,
    ) -> Result<FieldSelection<'_>, ReflectionAccessError> {
        if self.layout.lineage() != receiver.layout.lineage()
            || self.layout.ty() != receiver.layout.ty()
        {
            return Err(ReflectionAccessError::Type);
        }
        if self.generation != receiver.generation {
            return Err(ReflectionAccessError::Generation);
        }
        Ok(FieldSelection::Bound(self.index))
    }
}

/// An actor-owned lease on an already-boxed public interface.
pub struct InterfaceRoot {
    root: TypedRoot,
    lineage: u64,
}

impl InterfaceRoot {
    pub(in crate::api) fn ty(&self) -> &Ty {
        self.root.ty()
    }

    pub(in crate::api) fn lineage(&self) -> u64 {
        self.lineage
    }
}

/// An actor lease on a verified array or tuple, without access to its storage.
/// Its exact element types come from the rooted value, not the caller.
pub struct IndexedRoot(TypedRoot);

impl<T: ValueType> From<ArrayRoot<T>> for IndexedRoot {
    fn from(value: ArrayRoot<T>) -> Self {
        Self(value.root)
    }
}

impl IndexedRoot {
    pub(super) fn from_root(root: &TypedRoot) -> Option<Self> {
        matches!(root.ty().kind(), TyKind::Array(_) | TyKind::Tuple(_)).then(|| Self(root.clone()))
    }
}

/// Supported managed roots whose canonical type can be inspected by their actor.
pub trait ReflectedRoot: sealed::Root {}

impl<T: sealed::Root> ReflectedRoot for T {}

impl Runtime {
    /// Call the current implementation and retain its public struct result on this actor.
    pub fn call_struct<A: CallParameters>(
        &mut self,
        function: &StructFunc<A>,
        inputs: A::Arguments<'_>,
    ) -> Result<StructRoot, ExecutionError> {
        self.call_struct_with_cancel(function, inputs, &CancellationToken::default())
    }

    /// Call a checked struct factory with the supplied cancellation token.
    pub fn call_struct_with_cancel<A: CallParameters>(
        &mut self,
        function: &StructFunc<A>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<StructRoot, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            let slot = vm.select_named(&function.entry, cancel)?;
            if !vm.owns_struct_layout(&function.layout) {
                return Err(Fault::InvalidHandle.into());
            }
            let value = A::execute(inputs, vm, cancel, None, |vm, args| {
                vm.run_current(slot, args, cancel)
            })?;
            let Value::Ref(root) = value else {
                return Err(Fault::InvalidAggregateLayout.into());
            };
            Ok(StructRoot::new(vm, &function.layout, root)?)
        })
    }

    /// Call the current body of a checked Script method on this actor's struct.
    pub fn call_method<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &StructMethod<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<R, ExecutionError> {
        self.call_method_with_cancel(receiver, method, inputs, &CancellationToken::default())
    }

    /// Call a checked Script method with the supplied cancellation token.
    pub fn call_method_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &StructMethod<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            let slot = vm.select_named(&method.function.entry, cancel)?;
            if receiver.layout.lineage() != method.layout.lineage() {
                return Err(Fault::InvalidAggregateLayout.into());
            }
            vm.check_struct_root(&method.layout, &receiver.root)?;
            let result = A::execute(inputs, vm, cancel, Some(&receiver.root), |vm, args| {
                vm.run_current(slot, args, cancel)
            })?;
            Ok(R::finish(result, vm, cancel)?)
        })
    }

    /// Evaluate the current method body once to obtain its exact Future.
    pub fn create_method_future<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &AsyncStructMethod<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<FutureRoot<R>, ExecutionError> {
        self.call_method_with_cancel(receiver, &method.0, inputs, cancel)
    }

    /// Evaluate the method factory and admit the resulting Future before returning.
    pub fn submit_async_method<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &AsyncStructMethod<A, R>,
        inputs: A::Arguments<'_>,
    ) -> Result<Task<R>, ExecutionError> {
        self.submit_async_method_with_cancel(
            receiver,
            method,
            inputs,
            &CancellationToken::default(),
        )
    }

    /// Check cancellation through admission. Use the returned task to cancel later.
    pub fn submit_async_method_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        receiver: &StructRoot,
        method: &AsyncStructMethod<A, R>,
        inputs: A::Arguments<'_>,
        cancel: &CancellationToken,
    ) -> Result<Task<R>, ExecutionError> {
        let future = self.create_method_future(receiver, method, inputs, cancel)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        Ok(Task::new(self.vm.start_task(&future.root)?))
    }

    /// Call a named function that returns a boxed public interface.
    pub fn call_interface_func<A: Parameters>(
        &mut self,
        function: &InterfaceFunc<A>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<InterfaceRoot, ExecutionError> {
        let arguments = A::encode(inputs);
        let value = self.with_execution_cancel(cancel, |vm, cancel| {
            vm.run_named(&function.entry, arguments.as_ref(), cancel)
        })?;
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidInterface.into());
        };
        if root.ty() != &function.view {
            return Err(Fault::InvalidInterface.into());
        }
        Ok(InterfaceRoot {
            root,
            lineage: function.lineage,
        })
    }

    /// Invoke the current linked implementation for this actor's boxed receiver.
    pub fn call_interface_method<A: Parameters, R: ValueType>(
        &mut self,
        receiver: &InterfaceRoot,
        method: &InterfaceMethod<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<R, ExecutionError> {
        let arguments = A::encode(inputs);
        let value = self.with_execution_cancel(cancel, |vm, cancel| {
            vm.run_reflected_interface(&method.binding, &receiver.root, arguments.as_ref(), cancel)
        })?;
        Ok(R::read(value))
    }

    /// Evaluate the current interface method body once to obtain its exact Future.
    pub fn create_interface_method_future<A: Parameters, R: ValueType>(
        &mut self,
        receiver: &InterfaceRoot,
        method: &AsyncInterfaceMethod<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<FutureRoot<R>, ExecutionError> {
        self.call_interface_method(receiver, &method.0, inputs, cancel)
    }

    /// Evaluate the interface method factory and admit its Future before returning.
    pub fn submit_async_interface_method<A: Parameters, R: ValueType>(
        &mut self,
        receiver: &InterfaceRoot,
        method: &AsyncInterfaceMethod<A, R>,
        inputs: A::Inputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<Task<R>, ExecutionError> {
        let future = self.create_interface_method_future(receiver, method, inputs, cancel)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        Ok(Task::new(self.vm.start_task(&future.root)?))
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
        Ok(T::read(value))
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

    /// Read a declared public field without invoking script. Strings and exported
    /// structs receive independent leases. Private fields count as missing.
    pub fn get_struct_field_dynamic_rooted(
        &mut self,
        receiver: &StructRoot,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<DynamicValue, ReflectionAccessError> {
        let root = receiver.checked_root(&self.vm)?;
        let (value, (ty, layout)) = self.vm.read_public_field(
            &receiver.layout,
            root,
            FieldSelection::Name(name),
            |image, ty| {
                if let TyKind::Builtin(kind) = ty.kind() {
                    let scalar =
                        ValType::builtin(*kind).map_err(|_| ReflectionAccessError::Unsupported)?;
                    return Ok((scalar, None));
                }
                let layout = receiver
                    .layout
                    .nested_layout(image, ty)
                    .ok_or(ReflectionAccessError::Unsupported)?;
                Ok((ValType::Struct(ty.clone()), Some(layout)))
            },
            cancel,
        )?;
        Ok(DynamicValue::decode(
            &mut self.vm,
            &ty,
            layout.as_ref(),
            value,
            StringOutput::Rooted,
            cancel,
        )?)
    }

    /// Read a declared public field of exactly `T`. Managed results get their
    /// own actor root; the caller does not need to keep the receiver alive.
    pub fn reflect_get_field<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<T, ReflectionAccessError> {
        let value = self.vm.reflect_get_field(
            &receiver.layout,
            &receiver.root,
            FieldSelection::Name(name),
            &T::ty(),
            cancel,
        )?;
        Ok(T::read(value))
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
            FieldSelection::Name(name),
            (&T::ty(), T::argument(value)),
            cancel,
        )
    }

    /// Read a bound field with the exact applied type and allocation generation.
    pub fn get<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        field: &StructField<T>,
    ) -> Result<T, ReflectionAccessError> {
        self.get_with_cancel(receiver, field, &CancellationToken::default())
    }

    /// Perform the bound field get with cooperative cancellation.
    pub fn get_with_cancel<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        field: &StructField<T>,
        cancel: &CancellationToken,
    ) -> Result<T, ReflectionAccessError> {
        let selection = field.selection(receiver)?;
        let value = self.vm.reflect_get_field(
            &receiver.layout,
            &receiver.root,
            selection,
            &T::ty(),
            cancel,
        )?;
        Ok(T::read(value))
    }

    /// Replace a bound public var only on its matching actor and generation.
    pub fn set<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        field: &StructField<T>,
        value: T::Input<'_>,
    ) -> Result<(), ReflectionAccessError> {
        self.set_with_cancel(receiver, field, value, &CancellationToken::default())
    }

    /// Perform the bound field set with cooperative cancellation.
    pub fn set_with_cancel<T: ValueType>(
        &mut self,
        receiver: &StructRoot,
        field: &StructField<T>,
        value: T::Input<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), ReflectionAccessError> {
        let selection = field.selection(receiver)?;
        self.vm.reflect_set_field(
            &receiver.layout,
            &receiver.root,
            selection,
            (&T::ty(), T::argument(value)),
            cancel,
        )
    }
}

mod sealed {
    use kagari_types::ty::Ty;

    use crate::{
        api::value::{FutureRoot, StringRoot, ValueType},
        vm::{ExecutionError, Fault, TypedRoot},
    };

    use super::{IndexedRoot, InterfaceRoot, Runtime, StructRoot};

    pub trait Root {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError>;
    }

    impl Root for StructRoot {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError> {
            runtime.vm.check_struct_root(&self.layout, &self.root)?;
            Ok(self.root.ty())
        }
    }

    impl Root for InterfaceRoot {
        fn checked_type<'a>(&'a self, runtime: &Runtime) -> Result<&'a Ty, ExecutionError> {
            heap_root_type(runtime, &self.root)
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
