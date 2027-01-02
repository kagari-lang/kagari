use std::marker::PhantomData;

use kagari_exec::abi::representation::SlotBank;
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use super::runtime::conversion::{CallArgument, CallParameters, CallResult};

use crate::{
    host::{HostHandle, HostType},
    native::binding::{ReferenceType, host::HostDeclaration},
    native::managed::ManagedType,
    scalar::Scalar,
    task::scope::scope_type,
    vm::{
        Argument, Fault, TypedRoot, Value, Vm,
        conversion::types::{Codec, ValueReference},
    },
};

/// A synchronous function value retained by its originating actor's root slab.
/// Clones share the lease. Moving it between threads does not transfer execution
/// authority. Generated closures keep their captures and body; named functions
/// follow the actor's adopted publication.
///
/// Detached producers cannot accept actor-local callbacks, even though the
/// lease itself is `Send + Sync`.
///
/// ```compile_fail,E0277
/// use kagari_runtime::{compact::CallbackRoot, native::provider::{Async, IntoCallback}};
/// fn async_func<A>(_: impl IntoCallback<Async, A>) {}
/// async_func(|_: CallbackRoot<(), ()>| async {});
/// ```
///
/// ```compile_fail,E0277
/// use kagari_base::cancellation::CancellationToken;
/// use kagari_runtime::{
///     compact::{CallbackRoot, Completion, NativeFault},
///     native::provider::{IntoCallback, Pending},
/// };
/// fn pending_func<A>(_: impl IntoCallback<Pending, A>) {}
/// pending_func(|_: Completion<i32>, _: CancellationToken, _: CallbackRoot<(), ()>| {
///     Ok::<_, NativeFault>(())
/// });
/// ```
pub struct CallbackRoot<A, R> {
    pub(super) root: TypedRoot,
    signature: PhantomData<fn(A) -> R>,
}

impl<A, R> CallbackRoot<A, R> {
    pub(crate) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            signature: PhantomData,
        }
    }
}

impl<A, R> Clone for CallbackRoot<A, R> {
    fn clone(&self) -> Self {
        Self::new(self.root.clone())
    }
}

/// An immutable managed string. The lease keeps it live, but only the actor
/// that issued the lease may resolve it or pass it to script.
#[derive(Clone)]
pub struct StringRoot(pub(crate) TypedRoot);

/// An actor-owned array of one exact element type.
pub struct ArrayRoot<T> {
    pub(super) root: TypedRoot,
    element: PhantomData<fn() -> T>,
}

impl<T: ValueType> Parameter for ArrayRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        Ty::array(Box::new(T::ty()))
    }
}

impl<T: ValueType> sealed::Parameter for ArrayRoot<T> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: ValueType> ValueType for ArrayRoot<T> {}

// The bound signature or checked field selected the exact application.
// Move that type and its actor lease together. A provider queried again
// here can already be describing a different type.
fn bound_root(value: Value) -> TypedRoot {
    let Value::Ref(root) = value else {
        unreachable!("verified reference result of the bound signature");
    };
    debug_assert_eq!(SlotBank::for_value(root.ty()), SlotBank::Ref);
    root
}

impl<T: ValueType> sealed::ValueType for ArrayRoot<T> {
    fn read(value: Value) -> Self {
        let root = bound_root(value);
        debug_assert!(matches!(root.ty().kind(), TyKind::Array(_)));
        Self {
            root,
            element: PhantomData,
        }
    }
}

/// An actor-owned root for an exact structural record. Decode it with its actor.
pub struct ValueRoot<T> {
    pub(super) root: TypedRoot,
    result: PhantomData<fn() -> T>,
}

impl<T> ValueRoot<T> {
    pub(super) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            result: PhantomData,
        }
    }
}

/// Resolve a Host by the SDK payload registered in this installation.
pub enum Sdk {}

/// Use a static `HostDeclaration` independently of the Rust payload type.
pub enum Declared {}

pub(crate) trait HostMode<T> {
    fn check_installation(vm: &Vm) -> Result<(), Fault>;
}

impl<T: HostType> HostMode<T> for Sdk {
    fn check_installation(vm: &Vm) -> Result<(), Fault> {
        vm.sdk_host_schema::<T>().map(|_| ())
    }
}

impl<D: HostDeclaration> HostMode<D> for Declared {
    fn check_installation(_: &Vm) -> Result<(), Fault> {
        Ok(())
    }
}

/// Actor-local capability for a registered Rust payload. The actor retains the
/// payload until explicit removal or shutdown. This token holds no Rust borrow.
#[allow(
    private_bounds,
    reason = "only the runtime defines Host identity modes"
)]
pub struct RegisteredHost<T, M: HostMode<T> = Sdk> {
    handle: HostHandle,
    declaration: PhantomData<fn(T) -> (T, M)>,
}

#[allow(
    private_bounds,
    reason = "only the runtime defines Host identity modes"
)]
impl<T, M: HostMode<T>> RegisteredHost<T, M> {
    pub(super) fn new(handle: HostHandle) -> Self {
        Self {
            handle,
            declaration: PhantomData,
        }
    }

    pub(crate) fn handle(&self) -> HostHandle {
        self.handle
    }
}

/// Rooted script proxy for SDK payload `T` or a `Declared` Host identity.
/// Keeping the proxy alive does not prevent explicit removal by its Rust owner.
/// SDK results must be decoded by the owning actor, even after completion.
///
/// ```compile_fail,E0599
/// use kagari_runtime::compact::{HostRoot, HostType, Outcome};
/// fn detached<T: HostType>(outcome: &Outcome<HostRoot<T>>) {
///     let _ = outcome.result();
/// }
/// ```
#[allow(
    private_bounds,
    reason = "only the runtime defines Host identity modes"
)]
pub struct HostRoot<T, M: HostMode<T> = Sdk> {
    pub(super) root: TypedRoot,
    declaration: PhantomData<fn(T) -> (T, M)>,
}

#[allow(
    private_bounds,
    reason = "only the runtime defines Host identity modes"
)]
impl<T, M: HostMode<T>> HostRoot<T, M> {
    pub(super) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            declaration: PhantomData,
        }
    }
}

/// Actor-local lease for a registered Native payload of the exact Rust type.
pub struct NativeRoot<T> {
    pub(crate) root: TypedRoot,
    payload: PhantomData<fn() -> T>,
}

impl<T> NativeRoot<T> {
    pub(crate) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            payload: PhantomData,
        }
    }
}

/// Rooted permission to submit into a particular scope, not its owner.
#[derive(Clone)]
pub struct TaskScopeRoot(pub(super) TypedRoot);

/// An evaluated Future rooted in its owning actor, not an async factory or
/// a queued task. A detached Rust producer cannot access this root.
pub struct FutureRoot<T> {
    pub(super) root: TypedRoot,
    output: PhantomData<fn() -> T>,
}

impl<T> FutureRoot<T> {
    pub(super) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            output: PhantomData,
        }
    }
}

/// One exact, sealed argument carrier: an owned scalar or a borrowed root.
#[allow(
    private_bounds,
    reason = "argument construction is private to the runtime"
)]
pub trait Parameter:
    for<'a> CallArgument<Given<'a> = Self::Input<'a>>
    + for<'a> sealed::Parameter<Arg<'a> = Self::Input<'a>>
{
    type Input<'a>;

    fn ty() -> Ty;
}

/// A sealed argument carrier that can also be returned by a typed call.
#[allow(private_bounds, reason = "VM value decoding is private to the runtime")]
pub trait ValueType: Parameter + CallResult + sealed::ValueType + Sized + 'static {}

impl<T: Scalar> Parameter for T {
    type Input<'a> = T;

    fn ty() -> Ty {
        Ty::builtin(T::TYPE)
    }
}

impl<T: Scalar> sealed::Parameter for T {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        if T::TYPE == BuiltinType::Unit {
            Argument::Unit
        } else {
            Argument::Scalar(input.encode())
        }
    }
}

impl<T: Scalar> ValueType for T {}

impl<T: Scalar> sealed::ValueType for T {
    fn read(value: Value) -> T {
        match value {
            Value::Unit if T::TYPE == BuiltinType::Unit => T::decode(0),
            Value::Scalar(bits) if T::TYPE != BuiltinType::Unit => T::decode(bits),
            _ => None,
        }
        .expect("verified scalar result of the bound signature")
    }
}

impl Parameter for StringRoot {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        Ty::builtin(BuiltinType::String)
    }
}

impl sealed::Parameter for StringRoot {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.0)
    }
}

impl ValueType for StringRoot {}

impl sealed::ValueType for StringRoot {
    fn read(value: Value) -> Self {
        let root = bound_root(value);
        debug_assert_eq!(root.ty(), &Self::ty());
        Self(root)
    }
}

impl<T: ValueReference> Parameter for ValueRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        <T as Codec>::ty()
    }
}

impl<T: ValueReference> sealed::Parameter for ValueRoot<T> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: ValueReference> ValueType for ValueRoot<T> {}

impl<T: ValueReference> sealed::ValueType for ValueRoot<T> {
    fn read(value: Value) -> Self {
        Self::new(bound_root(value))
    }
}

impl<T: HostDeclaration> Parameter for HostRoot<T, Declared> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        Ty::host(T::declaration())
    }
}

impl<T: HostDeclaration> sealed::Parameter for HostRoot<T, Declared> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: HostDeclaration> ValueType for HostRoot<T, Declared> {}

impl<T: HostDeclaration> sealed::ValueType for HostRoot<T, Declared> {
    fn read(value: Value) -> Self {
        let root = bound_root(value);
        debug_assert!(matches!(root.ty().kind(), TyKind::Host(_)));
        Self::new(root)
    }
}

impl<T: ManagedType> Parameter for NativeRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        T::ty()
    }
}

impl<T: ManagedType> sealed::Parameter for NativeRoot<T> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: ManagedType> ValueType for NativeRoot<T> {}

impl<T: ManagedType> sealed::ValueType for NativeRoot<T> {
    fn read(value: Value) -> Self {
        let root = bound_root(value);
        debug_assert!(
            matches!(root.ty().kind(), TyKind::NativeObject(ty) if ty.declaration == T::TARGET.declaration())
        );
        Self::new(root)
    }
}

impl Parameter for TaskScopeRoot {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        scope_type()
    }
}

impl sealed::Parameter for TaskScopeRoot {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.0)
    }
}

pub(crate) fn future_type(output: Ty) -> Ty {
    Ty::native_object(NominalTy {
        declaration: future_declaration(),
        arguments: vec![output],
        associated_types: Default::default(),
    })
}

impl<T: ValueType> Parameter for FutureRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        future_type(T::ty())
    }
}

impl<T: ValueType> sealed::Parameter for FutureRoot<T> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: ValueType> ValueType for FutureRoot<T> {}

impl<T: ValueType> sealed::ValueType for FutureRoot<T> {
    fn read(value: Value) -> Self {
        let root = bound_root(value);
        debug_assert!(
            matches!(root.ty().kind(), TyKind::NativeObject(ty) if ty.declaration == future_declaration())
        );
        Self::new(root)
    }
}

/// The exact argument shape of a typed entry: `()` or a tuple of up to sixteen carriers.
/// Argument banks are constructed only during runtime admission.
///
/// ```compile_fail
/// use kagari_runtime::compact::Parameters;
///
/// fn raw<A: Parameters>(inputs: A::Inputs<'_>) {
///     let _ = A::encode(inputs);
/// }
/// ```
#[allow(private_bounds, reason = "bank encoding is private to the runtime")]
pub trait Parameters:
    for<'a> CallParameters<Arguments<'a> = Self::Inputs<'a>>
    + for<'a> sealed::Parameters<Args<'a> = Self::Inputs<'a>>
{
    type Inputs<'a>;
}

impl Parameters for () {
    type Inputs<'a> = ();
}

impl sealed::Parameters for () {
    type Args<'a> = <Self as Parameters>::Inputs<'a>;
    type Encoded<'a> = [Argument<'a>; 0];

    fn matches(types: &[Ty]) -> bool {
        types.is_empty()
    }

    fn encode<'a>((): ()) -> Self::Encoded<'a> {
        []
    }
}

macro_rules! parameters {
    ($last:literal, $prepare:ident; $($idx:literal $ty:ident $kind:ident $name:ident),+) => {
        impl<$($ty: Parameter),+> Parameters for ($($ty,)+) {
            type Inputs<'a> = ($($ty::Input<'a>,)+);
        }

        impl<$($ty: Parameter),+> sealed::Parameters for ($($ty,)+) {
            type Args<'a> = <Self as Parameters>::Inputs<'a>;
            type Encoded<'a> = [Argument<'a>; $last + 1];

            fn matches(types: &[Ty]) -> bool {
                types == [$($ty::ty()),+]
            }

            fn encode<'a>(($($name,)+): Self::Args<'a>) -> Self::Encoded<'a> {
                [$($ty::argument($name)),+]
            }
        }
    };
}

call_arities!(parameters);

pub(super) mod sealed {
    use kagari_types::ty::Ty;

    use crate::vm::{Argument, Value};

    pub(in crate::api) trait Parameter {
        type Arg<'a>;

        fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a>;
    }

    pub(in crate::api) trait ValueType {
        fn read(value: Value) -> Self;
    }

    pub(in crate::api) trait Parameters {
        type Args<'a>;
        type Encoded<'a>: AsRef<[Argument<'a>]>;

        fn matches(types: &[Ty]) -> bool;

        fn encode<'a>(inputs: Self::Args<'a>) -> Self::Encoded<'a>;
    }
}
