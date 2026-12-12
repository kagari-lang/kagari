//! Infer the exact Native adapter from an ordinary Rust scalar operation.

use std::sync::Arc;

use crate::scalar::Scalar;

use super::{
    Arguments, BoundAdapter, NativeFault, ResultEncoding,
    carrier::{Output, Parameters},
    signature,
};

/// Sealed to the same scalar decoders and result encodings as typed Native calls.
pub(crate) trait ScalarOperation<A> {
    fn adapter(self) -> BoundAdapter;
}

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
        impl<F, R, $($param,)*> ScalarOperation<($($param,)*)> for F
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            R: ScalarResult,
            $($param: Scalar,)*
        {
            fn adapter(self) -> BoundAdapter {
                BoundAdapter {
                    signature: signature::<($($param,)*), R::Value>(),
                    encoding: ResultEncoding::typed::<R::Value>(),
                    invoke: Arc::new(move |cx, next| {
                        let ($($arg,)*) = <($($param,)*) as Parameters>::decode(
                            &mut Arguments { cx: &cx, next },
                        )?;
                        self($($arg),*).finish().map(Output::encode)
                    }),
                }
            }
        }
    };
}

operation!();
operation!(A a);
operation!(A a, B b);
operation!(A a, B b, C c);
operation!(A a, B b, C c, D d);
