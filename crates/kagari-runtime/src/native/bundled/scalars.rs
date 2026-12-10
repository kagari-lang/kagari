//! Build exact bundled scalar adapters from width-matched Rust operations.
use crate::{
    native::bundled::{Binding, CompactBinding},
    scalar::Scalar,
};

pub struct ScalarBinding(CompactBinding);

impl ScalarBinding {
    pub fn function(self, name: &str) -> Binding {
        Binding::function(name, self.0)
    }

    pub fn method(self, header: &str, name: &str) -> Binding {
        Binding::method(header, name, self.0)
    }
}

pub fn unary<A: Scalar, R: Scalar>(
    operation: impl Fn(A) -> R + Copy + Send + Sync + 'static,
) -> ScalarBinding {
    unary_fallible(move |arg| Ok(operation(arg)))
}

pub fn binary<T: Scalar, A: Scalar>(operation: fn(T, A) -> T) -> ScalarBinding {
    binary_fallible(move |left, right| Ok(operation(left, right)))
}

macro_rules! bind {
    ($bind:ident; $($ty:ident $arg:ident),+) => {
        pub(crate) fn $bind<R: Scalar, $($ty: Scalar),+>(
            operation: impl Fn($($ty),+) -> Result<R, &'static str> + Copy + Send + Sync + 'static,
        ) -> ScalarBinding {
            let compact = CompactBinding::scalars([$($ty::TYPE),+], R::TYPE, move |[$($arg),+]| {
                $(let $arg = $ty::decode($arg).ok_or("invalid scalar carrier")?;)+
                operation($($arg),+).map(R::encode)
            });
            ScalarBinding(compact)
        }
    };
}

bind!(unary_fallible; A arg);
bind!(binary_fallible; A lhs, B rhs);
bind!(ternary; A first, B second, C third);
