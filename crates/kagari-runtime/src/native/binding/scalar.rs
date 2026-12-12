//! Infer the exact Native adapter from an ordinary Rust scalar operation.

use std::sync::Arc;

use crate::scalar::Scalar;

use super::{
    Arguments, IntoOperation, NativeFault, Operation, ResultEncoding,
    carrier::{Output, Parameters},
    signature,
};

trait ScalarResult {
    type Value: Output;

    fn finish(self) -> Result<Self::Value, NativeFault>;
}

impl<T: Scalar> ScalarResult for T {
    type Value = Self;

    fn finish(self) -> Result<Self, NativeFault> {
        Ok(self)
    }
}

impl<T: Scalar> ScalarResult for Option<T> {
    type Value = Self;

    fn finish(self) -> Result<Self, NativeFault> {
        Ok(self)
    }
}

impl<T: Scalar> ScalarResult for Result<T, NativeFault> {
    type Value = T;

    fn finish(self) -> Result<T, NativeFault> {
        self
    }
}

macro_rules! operation {
    ($($param:ident $arg:ident),*) => {
        impl<F, R, $($param,)*> IntoOperation<($($param,)*)> for F
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            R: ScalarResult,
            $($param: Scalar,)*
        {
            fn into_operation(self) -> Operation {
                Operation::bound(
                    signature::<($($param,)*), R::Value>(),
                    Arc::new(move |cx, next| {
                        let ($($arg,)*) = <($($param,)*) as Parameters>::decode(
                            &mut Arguments::new(&cx, next),
                        )?;
                        self($($arg),*).finish().map(Output::encode)
                    }),
                    ResultEncoding::typed::<R::Value>(),
                )
            }
        }
    };
}

operation!();
operation!(A a);
operation!(A a, B b);
operation!(A a, B b, C c);
operation!(A a, B b, C c, D d);
