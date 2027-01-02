//! Sealed argument preparation for calls and Future factories. Ordinary roots and
//! scalars keep their exact direct representation, even in a mixed tuple.

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fmt,
    marker::PhantomData,
};

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind};

use crate::{
    api::value::{
        ArrayRoot, CallbackRoot, Declared, FutureRoot, HostRoot, NativeRoot, Parameter, StringRoot,
        TaskScopeRoot, ValueRoot, ValueType, sealed,
    },
    code::Revision,
    heap::GcHeap,
    host::HostType,
    native::{
        binding::host::HostDeclaration,
        managed::NativeIdentity,
        provider::{ContextUses, ProviderIndex},
        shared::{Shared, SharedType},
    },
    scalar::ArrayElement,
    vm::{
        Argument, ExecutionError, Fault, TypedRoot, Value,
        conversion::{
            ConversionValue,
            derive::RecordDefinition,
            element::{Read, Types, Write},
            types::{CallContext, ValueReference, reference},
        },
        driver::{TaskOutput, future_output},
    },
};

use super::{Runtime, diagnostics::ConversionStage};

pub(in crate::api) enum Prepared<'a> {
    Direct(Argument<'a>),
    Owned(TypedRoot),
}

impl Prepared<'_> {
    #[inline]
    pub(in crate::api) fn argument(&self) -> Argument<'_> {
        match self {
            Self::Direct(value) => *value,
            Self::Owned(root) => Argument::Ref(root),
        }
    }
}

/// One sealed mapping to a public argument, with no VM carrier exposed.
#[allow(private_bounds, reason = "only Runtime can construct arguments")]
pub trait CallArgument: for<'a> Input<Arg<'a> = Self::Given<'a>> {
    type Given<'a>;
}

/// A tuple of directly carried, owned or borrowed arguments. The argument
/// bank is scoped to the call, including when the call creates a Future.
#[allow(private_bounds, reason = "execution and argument banks stay private")]
pub trait CallParameters: for<'a> Invoke<Args<'a> = Self::Arguments<'a>> {
    type Arguments<'a>;
}

/// A directly carried or converted result of a call or Future.
#[allow(private_bounds, reason = "only Runtime can decode script values")]
pub trait CallResult: Output + Sized + 'static {}

pub(in crate::api) trait Input {
    type Arg<'a>;

    // Entry-only carriers do not automatically become provider contracts.
    fn provider_type(_: &ProviderIndex, _: &mut ContextUses) -> Option<Ty> {
        None
    }

    fn accepts_input(ty: &Ty, image: &Revision) -> bool;

    fn prepare<'a>(
        input: Self::Arg<'a>,
        vm: &mut impl CallContext,
        cancel: &CancellationToken,
        index: usize,
    ) -> Result<Prepared<'a>, Fault>;
}

// Results use the same provider type and storage obligations as inputs.
pub(in crate::api) trait Output: Input + Sized {
    // Actor conversions (notably SDK Host roots) check authority at each read.
    const TASK_OUTPUT: TaskOutput = TaskOutput::Actor;

    fn accepts_result(ty: &Ty, image: &Revision) -> bool;

    fn finish(
        value: Value,
        vm: &mut impl CallContext,
        cancel: &CancellationToken,
    ) -> Result<Self, Fault>;
}

pub(in crate::api) trait Invoke {
    type Args<'a>;

    fn provider_params(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Vec<Ty>>;

    fn accepts(types: &[Ty], image: &Revision) -> bool;

    fn execute<Cx: CallContext>(
        inputs: Self::Args<'_>,
        vm: &mut Cx,
        cancel: &CancellationToken,
        leading: Option<&TypedRoot>,
        run: impl FnOnce(&mut Cx, &[Argument<'_>]) -> Result<Value, ExecutionError>,
    ) -> Result<Value, ExecutionError>;
}

pub(crate) fn callback_type<A: CallParameters, R: CallResult>(
    index: &ProviderIndex,
    uses: &mut ContextUses,
) -> Option<Ty> {
    let ty = Ty::new(TyKind::Function {
        params: A::provider_params(index, uses)?,
        result: Box::new(R::provider_type(index, uses)?),
    });
    ty.within_wire_limits().then_some(ty)
}

pub(crate) fn invoke_callback<A: CallParameters, R: CallResult, Cx: CallContext>(
    cx: &mut Cx,
    callback: &CallbackRoot<A, R>,
    inputs: A::Arguments<'_>,
    cancel: &CancellationToken,
    run: impl FnOnce(&mut Cx, &TypedRoot, &[Argument<'_>]) -> Result<Value, ExecutionError>,
) -> Result<R, ExecutionError> {
    // Reject foreign leases before any argument codec can run script. Resolve
    // the slot again at entry because conversion may relocate the callable.
    cx.root_types(&callback.root)?;
    let value = A::execute(inputs, cx, cancel, None, |cx, args| {
        run(cx, &callback.root, args)
    })?;
    Ok(R::finish(value, cx, cancel)?)
}

impl CallParameters for () {
    type Arguments<'a> = ();
}

impl Invoke for () {
    type Args<'a> = ();

    fn provider_params(_: &ProviderIndex, _: &mut ContextUses) -> Option<Vec<Ty>> {
        Some(Vec::new())
    }

    fn accepts(types: &[Ty], _: &Revision) -> bool {
        types.is_empty()
    }

    fn execute<Cx: CallContext>(
        (): (),
        vm: &mut Cx,
        _: &CancellationToken,
        leading: Option<&TypedRoot>,
        run: impl FnOnce(&mut Cx, &[Argument<'_>]) -> Result<Value, ExecutionError>,
    ) -> Result<Value, ExecutionError> {
        match leading {
            Some(root) => run(vm, &[Argument::Ref(root)]),
            None => run(vm, &[]),
        }
    }
}

macro_rules! tuple {
    ($last:literal, $prepare:ident; $($idx:literal $ty:ident $kind:ident $arg:ident),+) => {
        impl<$($ty: CallArgument),+> CallParameters for ($($ty,)+) {
            type Arguments<'a> = ($($ty::Given<'a>,)+);
        }

        impl<$($ty: CallArgument),+> Invoke for ($($ty,)+) {
            type Args<'a> = <Self as CallParameters>::Arguments<'a>;

            fn provider_params(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Vec<Ty>> {
                Some(vec![$($ty::provider_type(index, uses)?),+])
            }

            fn accepts(types: &[Ty], image: &Revision) -> bool {
                matches!(types, [$($arg,)+] if $($ty::accepts_input($arg, image))&&+)
            }

            fn execute<Cx: CallContext>(
                ($($arg,)+): Self::Args<'_>,
                vm: &mut Cx,
                cancel: &CancellationToken,
                leading: Option<&TypedRoot>,
                run: impl FnOnce(&mut Cx, &[Argument<'_>]) -> Result<Value, ExecutionError>,
            ) -> Result<Value, ExecutionError> {
                let prepared = [$($ty::prepare($arg, vm, cancel, $idx)?,)+];
                match leading {
                    Some(root) => run(vm, &[Argument::Ref(root), $(prepared[$idx].argument()),+]),
                    None => run(vm, &[$(prepared[$idx].argument()),+]),
                }
            }
        }
    };
}

call_arities!(tuple);

macro_rules! direct_input {
    ($ty:ty $(, $param:ident: $bound:ident)?; $index:ident, $storage:ident => $project:expr) => {
        impl $(<$param: $bound>)? CallArgument for $ty {
            type Given<'a> = <Self as Parameter>::Input<'a>;
        }

        impl $(<$param: $bound>)? Input for $ty {
            type Arg<'a> = <Self as Parameter>::Input<'a>;

            fn provider_type($index: &ProviderIndex, $storage: &mut ContextUses) -> Option<Ty> {
                $project
            }

            fn accepts_input(ty: &Ty, _: &Revision) -> bool {
                *ty == <Self as Parameter>::ty()
            }

            // Expose the infallible direct carrier to downstream tuple monomorphizations.
            #[inline]
            fn prepare<'a>(input: Self::Arg<'a>, _: &mut impl CallContext, _: &CancellationToken, _: usize)
                -> Result<Prepared<'a>, Fault> {
                Ok(Prepared::Direct(<Self as sealed::Parameter>::argument(input)))
            }
        }
    };
}

macro_rules! direct {
    ($index:ident, $storage:ident => $project:expr; $($ty:ty $([$param:ident: $bound:ident])?),+ $(,)?) => {$(
        direct_input!($ty $(, $param: $bound)?; $index, $storage => $project);

        impl $(<$param: $bound>)? CallResult for $ty {}

        impl $(<$param: $bound>)? Output for $ty {
            // Outcome::result can read this lease without borrowing the actor.
            const TASK_OUTPUT: TaskOutput = TaskOutput::Detached;

            fn accepts_result(ty: &Ty, _: &Revision) -> bool {
                *ty == <Self as Parameter>::ty()
            }

            #[inline]
            fn finish(value: Value, _: &mut impl CallContext, _: &CancellationToken) -> Result<Self, Fault> {
                Ok(<Self as sealed::ValueType>::read(value))
            }
        }
    )+};
}

direct_input!(TaskScopeRoot; _index, _storage => None);
direct!(_index, _storage => None; HostRoot<T, Declared> [T: HostDeclaration]);
direct!(_index, _storage => Some(<Self as Parameter>::ty());
    (), bool, char, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64, StringRoot,
);
direct!(index, uses => {
    let element = T::provider_type(index, uses)?;
    (element == T::ty()).then(|| Ty::array(Box::new(element)))
}; ArrayRoot<T> [T: ValueType]);
direct!(index, uses => {
    let ty = T::resolve(Types::Preparing(index, &mut uses.values))?;
    (ty == <Self as Parameter>::ty()).then_some(ty)
}; ValueRoot<T> [T: ValueReference]);

impl<T: HostType> CallArgument for HostRoot<T> {
    type Given<'a> = &'a Self;
}

impl<T: HostType> Input for HostRoot<T> {
    type Arg<'a> = &'a Self;

    fn provider_type(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty> {
        let ty = index.host::<T>()?;
        let TyKind::Host(owner) = ty.kind() else {
            return None;
        };
        // A different provider index can project the same declaration for another T.
        uses.hosts
            .push((owner.declaration.clone(), TypeId::of::<T>()));
        Some(ty)
    }

    fn accepts_input(ty: &Ty, image: &Revision) -> bool {
        image
            .host_bindings()
            .and_then(|bindings| bindings.sdk_schema::<T>())
            .is_some_and(|schema| schema.ty() == ty)
    }

    fn prepare<'a>(
        input: Self::Arg<'a>,
        _: &mut impl CallContext,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        Ok(Prepared::Direct(Argument::Ref(&input.root)))
    }
}

impl<T: HostType> CallResult for HostRoot<T> {}

impl<T: HostType> Output for HostRoot<T> {
    fn accepts_result(ty: &Ty, image: &Revision) -> bool {
        Self::accepts_input(ty, image)
    }

    fn finish(
        value: Value,
        vm: &mut impl CallContext,
        _: &CancellationToken,
    ) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        vm.validate_sdk_host_result::<T>(&root)?;
        Ok(Self::new(root))
    }
}

// Only the output type needs the image's codec. The Future itself crosses
// the factory boundary as a direct root, without polling or decoding it.
impl<R: CallResult> CallArgument for FutureRoot<R> {
    type Given<'a> = &'a Self;
}

impl<R: CallResult> Input for FutureRoot<R> {
    type Arg<'a> = &'a Self;

    fn accepts_input(ty: &Ty, image: &Revision) -> bool {
        Self::accepts_result(ty, image)
    }

    #[inline]
    fn prepare<'a>(
        input: Self::Arg<'a>,
        _: &mut impl CallContext,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        Ok(Prepared::Direct(Argument::Ref(&input.root)))
    }
}

impl<R: CallResult> CallResult for FutureRoot<R> {}

impl<R: CallResult> Output for FutureRoot<R> {
    fn accepts_result(ty: &Ty, image: &Revision) -> bool {
        future_output(ty).is_some_and(|output| R::accepts_result(output, image))
    }

    #[inline]
    fn finish(
        value: Value,
        _: &mut impl CallContext,
        _: &CancellationToken,
    ) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        debug_assert!(future_output(root.ty()).is_some());
        Ok(Self::new(root))
    }
}

// Static low-level Parameter carriers require an exact target. The SDK
// can also bind a module-relative payload against this particular image.
impl<T: NativeIdentity> CallArgument for NativeRoot<T> {
    type Given<'a> = &'a Self;
}

impl<T: NativeIdentity> Input for NativeRoot<T> {
    type Arg<'a> = &'a Self;

    fn provider_type(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty> {
        index.native::<T>(&mut uses.values.storage)
    }

    fn accepts_input(ty: &Ty, image: &Revision) -> bool {
        let TyKind::NativeObject(target) = ty.kind() else {
            return false;
        };
        let storage = image.native_storage();
        if let Some(installed) = storage.payload_type::<T>() {
            return installed == *ty;
        }
        // An exact marker cannot alias another carrier's installed payload.
        !storage.contains(&target.declaration) && T::exact_type().as_ref() == Some(ty)
    }

    fn prepare<'a>(
        input: Self::Arg<'a>,
        _: &mut impl CallContext,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        Ok(Prepared::Direct(Argument::Ref(&input.root)))
    }
}

impl<T: NativeIdentity> CallResult for NativeRoot<T> {}

impl<T: NativeIdentity> Output for NativeRoot<T> {
    fn accepts_result(ty: &Ty, image: &Revision) -> bool {
        Self::accepts_input(ty, image)
    }

    fn finish(
        value: Value,
        _: &mut impl CallContext,
        _: &CancellationToken,
    ) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        Ok(Self::new(root))
    }
}

pub(in crate::api) trait Owned: Read + Write + 'static {}

// Structural results need the installed aggregate codec at consumption.
// String has its own replayable representation for independent waiters.
pub(in crate::api) trait Aggregate: Read + Write + 'static {}

impl<T: RecordDefinition + Read + Write> Aggregate for T {}

impl<T: SharedType> Aggregate for Shared<T> {}

impl<T: Aggregate> Owned for T {}

impl Owned for String {}

macro_rules! structural {
    ($ty:ty $(, $param:ident)*) => {
        impl<$($param: 'static),*> Aggregate for $ty where Self: Read + Write {}
    };
}

structural!(Vec<T>, T);
structural!(VecDeque<T>, T);
structural!(Box<[T]>, T);
structural!(HashSet<T, S>, T, S);
structural!(BTreeSet<T>, T);
structural!(HashMap<K, V, S>, K, V, S);
structural!(BTreeMap<K, V>, K, V);
structural!(Option<T>, T);
structural!(Result<T, E>, T, E);
structural!((A,), A);
structural!((A, B), A, B);
structural!((A, B, C), A, B, C);
structural!((A, B, C, D), A, B, C, D);

impl<T: Owned> CallArgument for T {
    type Given<'a> = Self;
}

impl<T: Owned> Input for T {
    type Arg<'a> = T;

    fn provider_type(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty> {
        T::element_type(Types::Preparing(index, &mut uses.values))
    }

    fn accepts_input(ty: &Ty, image: &Revision) -> bool {
        T::element_type(Types::image(image)).as_ref() == Some(ty)
    }

    fn prepare<'a>(
        input: T,
        vm: &mut impl CallContext,
        cancel: &CancellationToken,
        index: usize,
    ) -> Result<Prepared<'a>, Fault> {
        encode(vm, input, cancel, index).map(Prepared::Owned)
    }
}

impl<T: Owned> CallResult for T {}

impl<T: Owned> Output for T {
    fn accepts_result(ty: &Ty, image: &Revision) -> bool {
        T::accepts_input(ty, image)
    }

    fn finish(
        value: Value,
        vm: &mut impl CallContext,
        cancel: &CancellationToken,
    ) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        decode(vm, root, cancel)
    }
}

fn encode<T: Owned>(
    vm: &mut impl CallContext,
    value: T,
    cancel: &CancellationToken,
    index: usize,
) -> Result<TypedRoot, Fault> {
    vm.convert(cancel, |scope| reference(value.write(scope, 0)?))
        .map_err(|e| ConversionStage::Input { index }.failure(e))
}

fn decode<T: Owned>(
    vm: &mut impl CallContext,
    root: TypedRoot,
    cancel: &CancellationToken,
) -> Result<T, Fault> {
    vm.convert(cancel, |scope| {
        T::read(ConversionValue::from_root(root), scope, 0)
    })
    .map_err(|e| ConversionStage::Output.failure(e))
}

/// An actor-local lease on a value with an owned conversion. Pass by shared
/// reference to reuse the same script object, or copy via Runtime::snapshot.
pub struct Root<T> {
    value: TypedRoot,
    data: PhantomData<fn() -> T>,
}

impl<T> Root<T> {
    fn new(value: TypedRoot) -> Self {
        Self {
            value,
            data: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Root<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Root")
            .field("ty", self.value.ty())
            .finish_non_exhaustive()
    }
}

impl<T: Owned> CallArgument for Root<T> {
    type Given<'a> = &'a Self;
}

impl<T: Owned> Input for Root<T> {
    type Arg<'a> = &'a Self;

    fn provider_type(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty> {
        T::provider_type(index, uses)
    }

    fn accepts_input(ty: &Ty, image: &Revision) -> bool {
        T::accepts_input(ty, image)
    }

    fn prepare<'a>(
        input: Self::Arg<'a>,
        vm: &mut impl CallContext,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        check_root::<T>(vm, &input.value)?;
        Ok(Prepared::Direct(Argument::Ref(&input.value)))
    }
}

fn check_root<T: Owned>(vm: &impl CallContext, root: &TypedRoot) -> Result<(), Fault> {
    if T::element_type(vm.root_types(root)?).as_ref() != Some(root.ty()) {
        return Err(Fault::InvalidAggregateLayout);
    }
    Ok(())
}

impl<T: Owned> CallResult for Root<T> {}

impl<T: Owned> Output for Root<T> {
    fn accepts_result(ty: &Ty, image: &Revision) -> bool {
        T::accepts_input(ty, image)
    }

    fn finish(
        value: Value,
        _: &mut impl CallContext,
        _: &CancellationToken,
    ) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        Ok(Self::new(root))
    }
}

#[allow(
    private_bounds,
    reason = "root operations are restricted to Runtime's sealed reference codecs"
)]
impl Runtime {
    /// Convert once and keep the resulting object alive on this actor.
    pub fn root<T: Owned>(&mut self, value: T) -> Result<Root<T>, ExecutionError> {
        self.root_with_cancel(value, &CancellationToken::default())
    }

    /// Convert and root a value under the supplied cancellation token.
    pub fn root_with_cancel<T: Owned>(
        &mut self,
        value: T,
        cancel: &CancellationToken,
    ) -> Result<Root<T>, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            Ok(Root::new(encode(vm, value, cancel, 0)?))
        })
    }

    /// Copy the current contents of a live root into an owned Rust value.
    pub fn snapshot<R: SnapshotRoot>(&mut self, root: &R) -> Result<R::Output, ExecutionError> {
        self.snapshot_with_cancel(root, &CancellationToken::default())
    }

    /// Validate and copy a root under the supplied cancellation token.
    pub fn snapshot_with_cancel<R: SnapshotRoot>(
        &mut self,
        root: &R,
        cancel: &CancellationToken,
    ) -> Result<R::Output, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            let value = root.source();
            check_root::<R::Output>(vm, value)?;
            Ok(decode(vm, value.clone(), cancel)?)
        })
    }
}

/// A lease that can be copied through the actor's conversion budget.
#[allow(private_bounds, reason = "the VM root and conversion codec are sealed")]
pub trait SnapshotRoot: Source {
    type Output: Owned;
}

pub(super) trait Source {
    fn source(&self) -> &TypedRoot;
}

impl<T: Owned> SnapshotRoot for Root<T> {
    type Output = T;
}

impl<T: Owned> Source for Root<T> {
    fn source(&self) -> &TypedRoot {
        &self.value
    }
}

impl SnapshotRoot for StringRoot {
    type Output = String;
}

impl Source for StringRoot {
    fn source(&self) -> &TypedRoot {
        &self.0
    }
}

impl<T: ArrayElement> SnapshotRoot for ArrayRoot<T> {
    type Output = Vec<T>;
}

impl<T: ArrayElement> Source for ArrayRoot<T> {
    fn source(&self) -> &TypedRoot {
        &self.root
    }
}

/// A lease with a direct view bounded by the actor borrow.
#[allow(
    private_bounds,
    reason = "only typed Runtime leases can project heap data"
)]
pub trait BorrowRoot: View<Self::View> {
    type View: ?Sized;
}

pub(super) trait View<T: ?Sized> {
    fn view<'a>(&self, actor: &'a Runtime) -> Result<&'a T, ExecutionError>;
}

impl BorrowRoot for StringRoot {
    type View = str;
}

impl StringRoot {
    pub(crate) fn borrow_on<'a>(&self, heap: &'a GcHeap) -> Result<&'a str, Fault> {
        let slot = heap.root_slot(self.0.root())?;
        // SAFETY: the live string belongs to this actor. Its borrow excludes GC.
        Ok(unsafe { heap.string(slot) }?)
    }
}

impl View<str> for StringRoot {
    fn view<'a>(&self, actor: &'a Runtime) -> Result<&'a str, ExecutionError> {
        Ok(self.borrow_on(&actor.vm.heap)?)
    }
}

impl<T: ArrayElement> BorrowRoot for ArrayRoot<T> {
    type View = [T];
}

impl<T: ArrayElement> View<[T]> for ArrayRoot<T> {
    fn view<'a>(&self, actor: &'a Runtime) -> Result<&'a [T], ExecutionError> {
        let heap = &actor.vm.heap;
        let slot = heap.root_slot(self.root.root()).map_err(Fault::from)?;
        // SAFETY: the exact element type was bound at ingress. Root release
        // is deferred until mutable actor access, excluded by this borrow.
        unsafe { heap.array_slice(slot) }.map_err(|error| Fault::from(error).into())
    }
}
