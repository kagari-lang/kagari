use std::marker::PhantomData;

use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use super::runtime::conversion::{CallArgument, CallParameters, CallResult};

use crate::{
    host::HostHandle,
    native::binding::{ReferenceType, host::HostDeclaration},
    native::managed::ManagedType,
    scalar::Scalar,
    task::scope::scope_type,
    vm::{
        Argument, TypedRoot, Value,
        dto::types::{Codec, DtoReference},
    },
};

/// An immutable managed string. The lease keeps it live, but only the actor
/// that issued the lease may resolve it or pass it to script.
pub struct StringRoot(pub(super) TypedRoot);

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

impl<T: ValueType> sealed::ValueType for ArrayRoot<T> {
    fn read(value: &Value) -> Self {
        let Value::Ref(root) = value else {
            unreachable!("verified Array result of the bound signature");
        };
        debug_assert_eq!(root.ty(), &Self::ty());
        Self {
            root: TypedRoot {
                ty: root.ty().clone(),
                root: root.root().clone(),
            },
            element: PhantomData,
        }
    }
}

/// An actor-owned root for an exact structural DTO. Decode it with its actor.
pub struct DtoRoot<T> {
    pub(super) root: TypedRoot,
    result: PhantomData<fn() -> T>,
}

impl<T> DtoRoot<T> {
    pub(super) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            result: PhantomData,
        }
    }
}

/// Actor-local capability for a registered Rust payload. The actor retains the
/// payload until explicit removal or shutdown. This token holds no Rust borrow.
pub struct RegisteredHost<T> {
    handle: HostHandle,
    declaration: PhantomData<fn() -> T>,
}

impl<T> RegisteredHost<T> {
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

/// Rooted script proxy for an actor-local Host capability of declaration `T`.
/// Keeping the proxy alive does not prevent explicit removal by its Rust owner.
pub struct HostRoot<T> {
    root: TypedRoot,
    declaration: PhantomData<fn() -> T>,
}

impl<T> HostRoot<T> {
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
pub struct TaskScopeRoot(pub(super) TypedRoot);

impl Clone for TaskScopeRoot {
    fn clone(&self) -> Self {
        Self(TypedRoot {
            ty: self.0.ty().clone(),
            root: self.0.root().clone(),
        })
    }
}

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
    fn read(value: &Value) -> T {
        match *value {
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
    fn read(value: &Value) -> Self {
        let Value::Ref(root) = value else {
            unreachable!("verified String result of the bound signature");
        };
        debug_assert_eq!(root.ty(), &Self::ty());
        Self(TypedRoot {
            ty: root.ty().clone(),
            root: root.root().clone(),
        })
    }
}

impl<T: DtoReference> Parameter for DtoRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        <T as Codec>::ty()
    }
}

impl<T: DtoReference> sealed::Parameter for DtoRoot<T> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: DtoReference> ValueType for DtoRoot<T> {}

impl<T: DtoReference> sealed::ValueType for DtoRoot<T> {
    fn read(value: &Value) -> Self {
        let Value::Ref(root) = value else {
            unreachable!("verified DTO result of the bound signature");
        };
        debug_assert_eq!(root.ty(), &Self::ty());
        Self::new(TypedRoot {
            ty: root.ty().clone(),
            root: root.root().clone(),
        })
    }
}

impl<T: HostDeclaration> Parameter for HostRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        Ty::host(T::declaration())
    }
}

impl<T: HostDeclaration> sealed::Parameter for HostRoot<T> {
    type Arg<'a> = <Self as Parameter>::Input<'a>;

    fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

impl<T: HostDeclaration> ValueType for HostRoot<T> {}

impl<T: HostDeclaration> sealed::ValueType for HostRoot<T> {
    fn read(value: &Value) -> Self {
        let Value::Ref(root) = value else {
            unreachable!("verified Host result of the bound signature");
        };
        debug_assert_eq!(root.ty(), &Self::ty());
        Self::new(TypedRoot {
            ty: root.ty().clone(),
            root: root.root().clone(),
        })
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
    fn read(value: &Value) -> Self {
        let Value::Ref(root) = value else {
            unreachable!("verified Native result of the bound signature");
        };
        debug_assert_eq!(root.ty(), &Self::ty());
        Self::new(TypedRoot {
            ty: root.ty().clone(),
            root: root.root().clone(),
        })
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

impl<T: ValueType> Parameter for FutureRoot<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        Ty::native_object(NominalTy {
            declaration: future_declaration(),
            arguments: vec![T::ty()],
            associated_types: Default::default(),
        })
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
    fn read(value: &Value) -> Self {
        let Value::Ref(root) = value else {
            unreachable!("verified Future result of the bound signature");
        };
        debug_assert_eq!(root.ty(), &Self::ty());
        Self::new(TypedRoot {
            ty: root.ty().clone(),
            root: root.root().clone(),
        })
    }
}

/// The exact argument shape of a typed entry: `()` or a tuple of up to four carriers.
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
    ($count:literal; $( $name:ident : $ty:ident ),+) => {
        impl<$($ty: Parameter),+> Parameters for ($($ty,)+) {
            type Inputs<'a> = ($($ty::Input<'a>,)+);
        }

        impl<$($ty: Parameter),+> sealed::Parameters for ($($ty,)+) {
            type Args<'a> = <Self as Parameters>::Inputs<'a>;
            type Encoded<'a> = [Argument<'a>; $count];

            fn matches(types: &[Ty]) -> bool {
                types == [$($ty::ty()),+]
            }

            fn encode<'a>(($($name,)+): Self::Args<'a>) -> Self::Encoded<'a> {
                [$($ty::argument($name)),+]
            }
        }
    };
}

parameters!(1; a: A);
parameters!(2; a: A, b: B);
parameters!(3; a: A, b: B, c: C);
parameters!(4; a: A, b: B, c: C, d: D);

pub(super) mod sealed {
    use kagari_types::ty::Ty;

    use crate::vm::{Argument, Value};

    pub(in crate::api) trait Parameter {
        type Arg<'a>;

        fn argument<'a>(input: Self::Arg<'a>) -> Argument<'a>;
    }

    pub(in crate::api) trait ValueType {
        fn read(value: &Value) -> Self;
    }

    pub(in crate::api) trait Parameters {
        type Args<'a>;
        type Encoded<'a>: AsRef<[Argument<'a>]>;

        fn matches(types: &[Ty]) -> bool;

        fn encode<'a>(inputs: Self::Args<'a>) -> Self::Encoded<'a>;
    }
}
