use std::marker::PhantomData;

use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::kernel::{
    scalar::Scalar,
    vm::{Argument, TypedRoot, Value},
};

/// An immutable managed string. The lease keeps it live, but only the actor
/// that issued the lease may resolve it or pass it to script.
pub(in crate::kernel) struct StringRoot(pub(super) TypedRoot);

/// A pending Future input rooted in its owning actor. The producer holds no
/// VM state and cannot access this root.
pub(in crate::kernel) struct PendingScalar<T> {
    root: TypedRoot,
    output: PhantomData<fn() -> T>,
}

impl<T: Scalar> PendingScalar<T> {
    pub(super) fn new(root: TypedRoot) -> Self {
        Self {
            root,
            output: PhantomData,
        }
    }
}

pub(in crate::kernel) trait Parameter: sealed::Parameter {
    type Input<'a>;

    fn ty() -> Ty;

    fn argument<'a>(input: Self::Input<'a>) -> Argument<'a>;
}

pub(in crate::kernel) trait ValueType: Parameter + Sized {
    fn read(value: &Value) -> Self;
}

impl<T: Scalar> Parameter for T {
    type Input<'a> = T;

    fn ty() -> Ty {
        Ty::builtin(T::TYPE)
    }

    fn argument<'a>(input: Self::Input<'a>) -> Argument<'a> {
        if T::TYPE == BuiltinType::Unit {
            Argument::Unit
        } else {
            Argument::Scalar(input.encode())
        }
    }
}

impl<T: Scalar> ValueType for T {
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

    fn argument<'a>(input: Self::Input<'a>) -> Argument<'a> {
        Argument::Ref(&input.0)
    }
}

impl ValueType for StringRoot {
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

impl<T: Scalar> Parameter for PendingScalar<T> {
    type Input<'a> = &'a Self;

    fn ty() -> Ty {
        future_of::<T>()
    }

    fn argument<'a>(input: Self::Input<'a>) -> Argument<'a> {
        Argument::Ref(&input.root)
    }
}

pub(super) fn future_of<R: ValueType>() -> Ty {
    Ty::native_object(NominalTy {
        declaration: future_declaration(),
        arguments: vec![R::ty()],
        associated_types: Default::default(),
    })
}

/// The shape of a checked entry's arguments. Encodes directly into stack
/// arrays; call admission does not allocate an argument vector.
pub(in crate::kernel) trait Parameters: sealed::Parameters {
    type Inputs<'a>;
    type Encoded<'a>: AsRef<[Argument<'a>]>;

    fn matches(types: &[Ty]) -> bool;

    fn encode<'a>(inputs: Self::Inputs<'a>) -> Self::Encoded<'a>;
}

impl Parameters for () {
    type Inputs<'a> = ();
    type Encoded<'a> = [Argument<'a>; 0];

    fn matches(types: &[Ty]) -> bool {
        types.is_empty()
    }

    fn encode<'a>((): Self::Inputs<'a>) -> Self::Encoded<'a> {
        []
    }
}

macro_rules! parameters {
    ($count:literal; $( $name:ident : $ty:ident ),+) => {
        impl<$($ty: Parameter),+> sealed::Parameters for ($($ty,)+) {}

        impl<$($ty: Parameter),+> Parameters for ($($ty,)+) {
            type Inputs<'a> = ($($ty::Input<'a>,)+);
            type Encoded<'a> = [Argument<'a>; $count];

            fn matches(types: &[Ty]) -> bool {
                types == [$($ty::ty()),+]
            }

            fn encode<'a>(($($name,)+): Self::Inputs<'a>) -> Self::Encoded<'a> {
                [$($ty::argument($name)),+]
            }
        }
    };
}

parameters!(1; a: A);
parameters!(2; a: A, b: B);
parameters!(3; a: A, b: B, c: C);
parameters!(4; a: A, b: B, c: C, d: D);

mod sealed {
    use crate::kernel::scalar::Scalar;

    use super::{PendingScalar, StringRoot};

    pub trait Parameter {}

    impl<T: Scalar> Parameter for T {}

    impl Parameter for StringRoot {}

    impl<T: Scalar> Parameter for PendingScalar<T> {}

    pub trait Parameters {}

    impl Parameters for () {}
}
