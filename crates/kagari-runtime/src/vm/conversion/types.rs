//! Finite structural record carriers shared by the host and Native boundaries.

use std::{marker::PhantomData, slice, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    api::value::NativeRoot,
    code::{Descriptors, aggregate::FieldTag},
    heap::{GcError, storage::native::NativePayload},
    host::{HostStore, HostType},
    native::{
        binding::{NativeFault, ReferenceType},
        managed::{ManagedType, NativeIdentity},
        payload::NativeData,
        shared::{Shared, SharedType},
    },
    scalar::Scalar,
    vm::{Execution, Fault, TypedRoot, Vm, aggregate::enum_tag, host::validate_sdk_host_result},
};

use super::{
    ConversionAncestor, ConversionLayout, ConversionValue,
    element::{Element, Read, Resolve, Types, Write},
    enum_storage,
};

/// An exact script-side type carried by an owned Rust record conversion.
#[allow(
    private_bounds,
    reason = "only checked conversion code can register structural carriers"
)]
pub trait ConversionType: Codec + 'static {}

impl<T: Codec + 'static> ConversionType for T {}

/// A structural record that occupies the reference bank and can own an actor root.
#[allow(private_bounds, reason = "only reference-bank records may be rooted")]
pub trait ValueReference: ConversionType + Reference + Resolve {}

impl<T: ConversionType + Reference + Resolve> ValueReference for T {}

/// An owned Rust value that can enter the actor through its exact type.
#[allow(private_bounds, reason = "conversion is implemented by checked codecs")]
pub trait ValueEncode: ConversionType + Encode {}

impl<T: ConversionType + Encode> ValueEncode for T {}

/// An independent Rust value that can be read from the actor.
#[allow(private_bounds, reason = "conversion is implemented by checked codecs")]
pub trait ValueDecode: ConversionType + Decode {}

impl<T: ConversionType + Decode> ValueDecode for T {}

/// Select the exact reference type of a structural record at a Native boundary.
pub struct Converted<T>(PhantomData<fn() -> T>);

/// Resource bounds for one directional conversion.
#[derive(Debug, Clone, Copy)]
pub struct ConversionLimits {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_string_bytes: usize,
}

impl Default for ConversionLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_nodes: 1_000_000,
            max_string_bytes: 16 * 1024 * 1024,
        }
    }
}

pub(crate) trait Reference {}

pub(crate) trait Codec: Sized {
    fn ty() -> Ty;
}

pub(crate) trait Encode<Route = ()>: Resolve<Route> {
    fn encode(self, scope: &mut Conversion<'_, '_>, depth: usize)
    -> Result<ConversionValue, Fault>;
}

pub(crate) trait Decode<Route = ()>: Resolve<Route> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault>;
}

pub(crate) struct Conversion<'scope, 'vm> {
    pub(super) execution: &'scope mut Execution<'vm>,
    pub(super) descriptors: Arc<Descriptors>,
    limits: ConversionLimits,
    nodes: usize,
    string_bytes: usize,
}

impl<'scope, 'vm> Conversion<'scope, 'vm> {
    pub(in crate::vm) fn new(
        execution: &'scope mut Execution<'vm>,
        limits: ConversionLimits,
    ) -> Self {
        let descriptors = Arc::clone(execution.native_descriptors());
        Self::with_descriptors(execution, limits, descriptors)
    }

    fn with_descriptors(
        execution: &'scope mut Execution<'vm>,
        limits: ConversionLimits,
        descriptors: Arc<Descriptors>,
    ) -> Self {
        Self {
            execution,
            descriptors,
            limits,
            nodes: 0,
            string_bytes: 0,
        }
    }

    pub(super) fn node(&mut self, depth: usize) -> Result<(), Fault> {
        self.execution.check_cancel()?;
        if depth > self.limits.max_depth || self.nodes == self.limits.max_nodes {
            return Err(GcError::LimitExceeded.into());
        }
        self.nodes += 1;
        Ok(())
    }

    pub(super) fn check_count(&self, len: usize, depth: usize) -> Result<(), Fault> {
        if len > self.limits.max_nodes.saturating_sub(self.nodes)
            || (len != 0 && depth > self.limits.max_depth)
        {
            return Err(GcError::LimitExceeded.into());
        }
        Ok(())
    }

    pub(super) fn check_ancestry(
        &self,
        root: &TypedRoot,
        mut ancestor: Option<&ConversionAncestor>,
    ) -> Result<(), Fault> {
        let slot = self.execution.heap.root_slot(root.root())?;
        // Equal immediate bits can belong to different logical nodes,
        // including a nested enum and its child. Only objects have identity.
        if slot.is_inline() {
            return Ok(());
        }
        while let Some(current) = ancestor {
            if self.execution.heap.root_slot(current.root.root())? == slot {
                return Err(Fault::ConversionCycle);
            }
            ancestor = current.parent.as_deref();
        }
        Ok(())
    }

    pub(super) fn string_bytes(&mut self, bytes: usize) -> Result<(), Fault> {
        self.execution.check_cancel()?;
        self.string_bytes = self
            .string_bytes
            .checked_add(bytes)
            .filter(|&used| used <= self.limits.max_string_bytes)
            .ok_or(Fault::ConversionStringLimit)?;
        Ok(())
    }

    fn tuple_layout<const N: usize>(&self, fields: [Ty; N]) -> Result<ConversionLayout, Fault> {
        ConversionLayout::new(
            Ty::tuple(fields.to_vec()),
            FieldTag::Tuple,
            fields.into_iter(),
            &self.descriptors.storage_layouts,
            self.execution.cancel,
        )
    }

    fn enum_layout(&self, ty: Ty, ordinal: u16) -> Result<ConversionLayout, Fault> {
        let variants = self
            .descriptors
            .aggregates
            .variants(&ty)
            .map_err(|_| Fault::InvalidAggregateLayout)?;
        let variant = variants
            .get(usize::from(ordinal))
            .ok_or(Fault::InvalidAggregateLayout)?;
        ConversionLayout::new(
            ty,
            FieldTag::Enum(ordinal),
            variant.payload.iter().cloned(),
            &self.descriptors.storage_layouts,
            self.execution.cancel,
        )
    }

    pub(super) fn enum_tag(&self, root: &TypedRoot, ty: &Ty) -> Result<u16, Fault> {
        if root.ty() != ty {
            return Err(Fault::InvalidAggregateLayout);
        }
        let slot = self.execution.heap.root_slot(root.root())?;
        let direct = enum_storage(&self.descriptors, ty)?.direct_tag();
        // SAFETY: the exact enum root resolves in this actor and remains owned.
        unsafe { enum_tag(self.execution.heap, slot, direct) }
    }

    pub(super) fn option_tags(&self, ty: &Ty) -> Result<(u16, u16), Fault> {
        let (layout, _) = self
            .descriptors
            .aggregates
            .native_option(ty)
            .map_err(|_| Fault::InvalidAggregateLayout)?;
        Ok((layout.none, layout.some))
    }

    pub(super) fn construct(
        &mut self,
        layout: &ConversionLayout,
        values: &[ConversionValue],
    ) -> Result<ConversionValue, Fault> {
        self.execution
            .conversion_construct_in(&self.descriptors, layout, values)
            .map(ConversionValue::from_root)
    }

    pub(super) fn snapshot(
        &mut self,
        layout: &ConversionLayout,
        value: ConversionValue,
    ) -> Result<Vec<ConversionValue>, Fault> {
        let ConversionValue::Ref(root, parent) = value else {
            return Err(Fault::InvalidAggregateLayout);
        };
        let storage = layout.storage(&self.descriptors)?;
        // A transparent enum aliases its payload. Check ancestry only when
        // visiting that child, after applying the logical enum's record limits.
        if storage.direct_tag().is_none() {
            self.check_ancestry(&root, parent.as_deref())?;
        }
        if layout.fields.len() > self.limits.max_nodes.saturating_sub(self.nodes) {
            return Err(GcError::LimitExceeded.into());
        }
        let mut values = self.execution.conversion_snapshot(layout, &root, storage)?;
        // A direct enum owns no physical node. Propagate the parent chain
        // unchanged so that its child is not its own ancestor.
        if storage.direct_tag().is_some() {
            if let [ConversionValue::Ref(_, ancestry)] = values.as_mut_slice() {
                *ancestry = parent;
            }
        } else if values
            .iter()
            .any(|value| matches!(value, ConversionValue::Ref(_, _)))
        {
            let ancestry = Arc::new(ConversionAncestor { root, parent });
            for value in &mut values {
                if let ConversionValue::Ref(_, parent) = value {
                    *parent = Some(Arc::clone(&ancestry));
                }
            }
        }
        Ok(values)
    }
}

pub(crate) fn reference(value: ConversionValue) -> Result<TypedRoot, Fault> {
    match value {
        ConversionValue::Ref(root, _) => Ok(root),
        ConversionValue::Scalar { .. } => Err(Fault::InvalidAggregateLayout),
    }
}

impl Execution<'_> {
    /// The producer and the awaiting frame can belong to different publications.
    /// Use the producer's retained layout and the receiving actor's limits.
    pub(in crate::vm) fn encode_pending<T: Write>(
        &mut self,
        value: T,
        descriptors: Arc<Descriptors>,
    ) -> Result<TypedRoot, Fault> {
        let mut scope = Conversion::with_descriptors(self, self.conversion_limits, descriptors);
        reference(value.write(&mut scope, 0)?)
    }

    pub(crate) fn encode_value<T: ValueReference + ValueEncode>(
        &mut self,
        value: T,
        limits: ConversionLimits,
    ) -> Result<TypedRoot, Fault> {
        reference(T::encode(value, &mut Conversion::new(self, limits), 0)?)
    }

    pub(crate) fn decode_value<T: ValueReference + ValueDecode>(
        &mut self,
        root: TypedRoot,
        limits: ConversionLimits,
    ) -> Result<T, Fault> {
        T::decode(
            ConversionValue::from_root(root),
            &mut Conversion::new(self, limits),
            0,
        )
    }
}

/// Conversion borrows either an idle actor or the active Native invocation.
/// Only the idle actor may acquire a new scratch loan.
pub(crate) trait CallContext {
    fn root_types(&self, root: &TypedRoot) -> Result<Types<'_>, Fault>;

    fn validate_sdk_host_result<T: HostType>(&mut self, root: &TypedRoot) -> Result<(), Fault>;

    fn convert<T>(
        &mut self,
        cancel: &CancellationToken,
        f: impl FnOnce(&mut Conversion<'_, '_>) -> Result<T, Fault>,
    ) -> Result<T, Fault>;
}

impl CallContext for Vm {
    fn root_types(&self, root: &TypedRoot) -> Result<Types<'_>, Fault> {
        self.heap.root_slot(root.root())?;
        Ok(self.conversion_types())
    }

    fn validate_sdk_host_result<T: HostType>(&mut self, root: &TypedRoot) -> Result<(), Fault> {
        validate_sdk_host_result::<T>(
            &self.view.revision,
            &self.heap,
            self.host.as_mut().map(HostStore::access).as_ref(),
            root,
        )
    }

    fn convert<T>(
        &mut self,
        cancel: &CancellationToken,
        f: impl FnOnce(&mut Conversion<'_, '_>) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        self.with_execution([0, 0], cancel, |execution| execution.convert(cancel, f))
    }
}

impl CallContext for Execution<'_> {
    fn root_types(&self, root: &TypedRoot) -> Result<Types<'_>, Fault> {
        self.heap.root_slot(root.root())?;
        Ok(Types::Linked(
            &self.native_descriptors().record_schemas,
            self.image.native_storage(),
        ))
    }

    fn validate_sdk_host_result<T: HostType>(&mut self, root: &TypedRoot) -> Result<(), Fault> {
        validate_sdk_host_result::<T>(self.image, self.heap, self.host.as_ref(), root)
    }

    fn convert<T>(
        &mut self,
        _: &CancellationToken,
        f: impl FnOnce(&mut Conversion<'_, '_>) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        f(&mut Conversion::new(self, self.conversion_limits))
    }
}

impl Vm {
    pub(crate) fn conversion_types(&self) -> Types<'_> {
        Types::image(&self.view.revision)
    }

    pub(crate) fn encode_string_argument(
        &mut self,
        value: &str,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<TypedRoot, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            let mut scope = Conversion::new(execution, limits);
            reference(scope.encode_str(value, 0)?)
        })
    }

    pub(crate) fn encode_value<T: ValueReference + ValueEncode>(
        &mut self,
        value: T,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<TypedRoot, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            execution.encode_value(value, limits)
        })
    }

    pub(crate) fn decode_value<T: ValueReference + ValueDecode>(
        &mut self,
        root: TypedRoot,
        limits: ConversionLimits,
        cancel: &CancellationToken,
    ) -> Result<T, Fault> {
        self.with_execution([0, 0], cancel, |execution| {
            execution.decode_value(root, limits)
        })
    }
}

macro_rules! scalars {
    ($($ty:ty),+ $(,)?) => {$(
        impl Resolve for $ty {
            fn resolve(_: Types<'_>) -> Option<Ty> {
                Some(<Self as Codec>::ty())
            }
        }

        impl Codec for $ty {
            fn ty() -> Ty {
                Ty::builtin(<Self as Scalar>::TYPE)
            }
        }

        impl Encode for $ty {
            fn encode(
                self,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<ConversionValue, Fault> {
                scope.node(depth)?;
                Ok(ConversionValue::from_scalar(self))
            }
        }

        impl Decode for $ty {
            fn decode(
                value: ConversionValue,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<Self, Fault> {
                scope.node(depth)?;
                value.scalar().ok_or(Fault::InvalidAggregateLayout)
            }
        }
    )+};
}

scalars!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64
);

macro_rules! host_width {
    ($ty:ty, $script:ty) => {
        impl Resolve for $ty {
            fn resolve(_: Types<'_>) -> Option<Ty> {
                Some(<Self as Codec>::ty())
            }
        }

        impl Codec for $ty {
            fn ty() -> Ty {
                <$script as Codec>::ty()
            }
        }

        impl Encode for $ty {
            fn encode(
                self,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<ConversionValue, Fault> {
                let value = <$script>::try_from(self).map_err(|_| Fault::InvalidAggregateLayout)?;
                <$script as Encode>::encode(value, scope, depth)
            }
        }

        impl Decode for $ty {
            fn decode(
                value: ConversionValue,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<Self, Fault> {
                let value = <$script as Decode>::decode(value, scope, depth)?;
                Self::try_from(value).map_err(|_| Fault::InvalidAggregateLayout)
            }
        }
    };
}

host_width!(isize, i64);
host_width!(usize, u64);

fn payload_type<T: NativeIdentity>(types: Types<'_>) -> Option<Ty> {
    match types {
        Types::Preparing(index, uses) => index.native::<T>(&mut uses.storage),
        Types::Linked(_, storage) => storage.payload_type::<T>(),
    }
}

impl<T: SharedType> Reference for Shared<T> {}

impl<T: SharedType> Resolve for Shared<T> {
    fn resolve(types: Types<'_>) -> Option<Ty> {
        payload_type::<Self>(types)
    }
}

impl<T: SharedType> Encode for Shared<T> {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        let (ty, tag) = scope
            .execution
            .image
            .native_storage()
            .allocation::<Self>()
            .map_err(|error| Fault::Native(error.into()))?;
        let root = scope
            .execution
            .alloc_payload_root(tag, self)
            .map_err(NativeFault::into_fault)?;
        Ok(ConversionValue::from_root(TypedRoot { ty, root }))
    }
}

impl<T: SharedType> Decode for Shared<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.node(depth)?;
        // Retain the Rust owner before releasing the actor-local root.
        borrow_payload::<Self>(scope, &reference(value)?).cloned()
    }
}

impl<T: NativeData + NativeIdentity> Reference for NativeRoot<T> {}

impl<T: NativeData + NativeIdentity> Resolve for NativeRoot<T> {
    fn resolve(types: Types<'_>) -> Option<Ty> {
        payload_type::<T>(types)
    }
}

impl<T: NativeData + ManagedType> Codec for NativeRoot<T> {
    fn ty() -> Ty {
        T::ty()
    }
}

impl<T: NativeData + NativeIdentity> Encode for NativeRoot<T> {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        self.encode_payload(scope, depth)
    }
}

impl<T: NativeData + NativeIdentity> Decode for NativeRoot<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        Self::decode_payload(value, scope, depth)
    }
}

impl<T: NativeData + NativeIdentity> NativeRoot<T> {
    pub(super) fn encode_payload(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        borrow_payload::<T>(scope, &self.root)?;
        Ok(ConversionValue::from_root(self.root))
    }

    pub(super) fn decode_payload(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.node(depth)?;
        let root = reference(value)?;
        borrow_payload::<T>(scope, &root)?;
        Ok(Self::new(root))
    }
}

fn borrow_payload<'a, T: NativePayload + NativeIdentity>(
    scope: &'a Conversion<'_, '_>,
    root: &TypedRoot,
) -> Result<&'a T, Fault> {
    if T::exact_type().is_some_and(|ty| root.ty() != &ty) {
        return Err(Fault::InvalidAggregateLayout);
    }
    let tag = scope
        .execution
        .image
        .native_storage()
        .tag::<T>(root.ty())
        .map_err(|error| Fault::Native(error.into()))?;
    Ok(scope.execution.heap.borrow_native::<T>(root.root(), tag)?)
}

impl Reference for String {}

impl Resolve for String {
    fn resolve(_: Types<'_>) -> Option<Ty> {
        Some(Self::ty())
    }
}

impl Codec for String {
    fn ty() -> Ty {
        Ty::builtin(BuiltinType::String)
    }
}

impl Encode for String {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.encode_str(&self, depth)
    }
}

impl Decode for String {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        const CHUNK_BYTES: usize = 4096;
        scope.node(depth)?;
        let root = reference(value)?;
        if root.ty() != &Self::ty() {
            return Err(Fault::InvalidAggregateLayout);
        }
        let slot = scope.execution.heap.root_slot(root.root())?;
        // SAFETY: this root owns a String in the current actor.
        let length = unsafe { scope.execution.heap.string(slot) }?.len();
        scope.string_bytes(length)?;
        let mut text = String::new();
        text.try_reserve_exact(length)
            .map_err(|_| Fault::AllocationFailure)?;
        // SAFETY: the root is still live and neither accounting nor Rust reserve
        // touched the actor. This copy only borrows the heap.
        let mut source = unsafe { scope.execution.heap.string(slot) }?;
        while !source.is_empty() {
            scope.execution.check_cancel()?;
            let (chunk, rest) = source.split_at(source.floor_char_boundary(CHUNK_BYTES));
            text.push_str(chunk);
            source = rest;
        }
        Ok(text)
    }
}

impl Conversion<'_, '_> {
    /// Admit a borrowed string before copying its bytes into the actor.
    pub(crate) fn encode_str(
        &mut self,
        text: &str,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        self.node(depth)?;
        self.string_bytes(text.len())?;
        self.make_string(text)
    }

    pub(super) fn make_string(&mut self, text: &str) -> Result<ConversionValue, Fault> {
        let slot = self.execution.copy_string(text)?;
        // SAFETY: this fresh String has not crossed a collecting operation.
        let root = unsafe { self.execution.heap.root(slot) }?;
        Ok(ConversionValue::from_root(TypedRoot {
            ty: String::ty(),
            root,
        }))
    }
}

impl<T: Reference> Reference for Box<T> {}

impl<T: Codec> Codec for Box<T> {
    fn ty() -> Ty {
        T::ty()
    }
}

impl<T: Element> Resolve for Box<T> {
    fn resolve(types: Types<'_>) -> Option<Ty> {
        T::element_type(types)
    }
}

impl<T: Write> Encode for Box<T> {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        T::write(*self, scope, depth)
    }
}

impl<T: Read> Decode for Box<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        T::read(value, scope, depth).map(Box::new)
    }
}

impl<T> Reference for Option<T> {}

impl<T: Codec> Codec for Option<T> {
    fn ty() -> Ty {
        binding::option(T::ty())
    }
}

impl<T: Element> Resolve for Option<T> {
    fn resolve(types: Types<'_>) -> Option<Ty> {
        T::element_type(types).map(binding::option)
    }
}

impl<T: Write> Encode for Option<T> {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        let ty = Self::checked(scope)?;
        let (none, some) = scope.option_tags(&ty)?;
        match self {
            None => scope.construct(&scope.enum_layout(ty, none)?, &[]),
            Some(value) => {
                let layout = scope.enum_layout(ty, some)?;
                let payload = value.write(scope, depth + 1)?;
                scope.construct(&layout, &[payload])
            }
        }
    }
}

impl<T: Read> Decode for Option<T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.node(depth)?;
        let ty = Self::checked(scope)?;
        let tag = scope.enum_tag(value.root()?, &ty)?;
        let (none, some) = scope.option_tags(&ty)?;
        let layout = scope.enum_layout(ty, tag)?;
        let mut members = scope.snapshot(&layout, value)?;
        if tag == none {
            Ok(None)
        } else if tag == some {
            let value = members.pop().ok_or(Fault::InvalidAggregateLayout)?;
            T::read(value, scope, depth + 1).map(Some)
        } else {
            Err(Fault::InvalidAggregateLayout)
        }
    }
}

impl<T, E> Reference for Result<T, E> {}

impl<T: Codec, E: Codec> Codec for Result<T, E> {
    fn ty() -> Ty {
        binding::result(T::ty(), E::ty())
    }
}

impl<T: Element, E: Element> Resolve for Result<T, E> {
    fn resolve(mut types: Types<'_>) -> Option<Ty> {
        Some(binding::result(
            types.element::<T>()?,
            types.element::<E>()?,
        ))
    }
}

impl<T: Write, E: Write> Encode for Result<T, E> {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        let layout = result_layout(scope, Self::checked(scope)?, u16::from(self.is_err()))?;
        let payload = match self {
            Ok(value) => value.write(scope, depth + 1)?,
            Err(error) => error.write(scope, depth + 1)?,
        };
        scope.construct(&layout, &[payload])
    }
}

impl<T: Read, E: Read> Decode for Result<T, E> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.node(depth)?;
        let ty = Self::checked(scope)?;
        let tag = scope.enum_tag(value.root()?, &ty)?;
        let layout = result_layout(scope, ty, tag)?;
        let mut members = scope.snapshot(&layout, value)?;
        let value = members.pop().ok_or(Fault::InvalidAggregateLayout)?;
        match tag {
            0 => T::read(value, scope, depth + 1).map(Ok),
            1 => E::read(value, scope, depth + 1).map(Err),
            _ => Err(Fault::InvalidAggregateLayout),
        }
    }
}

fn result_layout(scope: &Conversion<'_, '_>, ty: Ty, tag: u16) -> Result<ConversionLayout, Fault> {
    let TyKind::Enum(app) = ty.kind() else {
        return Err(Fault::InvalidAggregateLayout);
    };
    let variants = scope
        .descriptors
        .aggregates
        .variants(&ty)
        .map_err(|_| Fault::InvalidAggregateLayout)?;
    let ([ok, err], [ok_ty, err_ty]) = (variants, app.arguments.as_slice()) else {
        return Err(Fault::InvalidAggregateLayout);
    };
    if ok.declaration.name() != Some("Ok")
        || ok.payload.as_slice() != slice::from_ref(ok_ty)
        || ok.shape.labels().is_some()
        || err.declaration.name() != Some("Err")
        || err.payload.as_slice() != slice::from_ref(err_ty)
        || err.shape.labels().is_some()
    {
        return Err(Fault::InvalidAggregateLayout);
    }
    scope.enum_layout(ty, tag)
}

macro_rules! tuple {
    ($($ty:ident $value:ident),+ $(,)?) => {
        impl<$($ty),+> Reference for ($($ty,)+) {}

        impl<$($ty: Codec),+> Codec for ($($ty,)+) {
            fn ty() -> Ty {
                Ty::tuple(vec![$($ty::ty()),+])
            }
        }

        impl<$($ty: Element),+> Resolve for ($($ty,)+) {
            fn resolve(mut types: Types<'_>) -> Option<Ty> {
                Some(Ty::tuple(vec![$(types.element::<$ty>()?),+]))
            }
        }

        impl<$($ty: Write),+> Encode for ($($ty,)+) {
            fn encode(
                self,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<ConversionValue, Fault> {
                scope.node(depth)?;
                let ($($value,)+) = self;
                let layout = scope.tuple_layout([$($ty::checked(scope)?),+])?;
                let children = [$($value.write(scope, depth + 1)?),+];
                scope.construct(&layout, &children)
            }
        }

        impl<$($ty: Read),+> Decode for ($($ty,)+) {
            fn decode(
                value: ConversionValue,
                scope: &mut Conversion<'_, '_>,
                depth: usize,
            ) -> Result<Self, Fault> {
                scope.node(depth)?;
                let layout = scope.tuple_layout([$($ty::checked(scope)?),+])?;
                let mut children = scope.snapshot(&layout, value)?.into_iter();
                Ok(($($ty::read(
                    children.next().ok_or(Fault::InvalidAggregateLayout)?,
                    scope,
                    depth + 1,
                )?,)+))
            }
        }
    };
}

tuple!(A a);
tuple!(A a, B b);
tuple!(A a, B b, C c);
tuple!(A a, B b, C c, D d);
tuple!(A a, B b, C c, D d, E e);
tuple!(A a, B b, C c, D d, E e, F f);
tuple!(A a, B b, C c, D d, E e, F f, G g);
tuple!(A a, B b, C c, D d, E e, F f, G g, H h);
tuple!(A a, B b, C c, D d, E e, F f, G g, H h, I i);
tuple!(A a, B b, C c, D d, E e, F f, G g, H h, I i, J j);
tuple!(A a, B b, C c, D d, E e, F f, G g, H h, I i, J j, K k);
tuple!(A a, B b, C c, D d, E e, F f, G g, H h, I i, J j, K k, L l);
