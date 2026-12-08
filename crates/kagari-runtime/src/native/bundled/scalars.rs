//! Use the same Rust scalar operation in both bundled installation paths.
use crate::{
    error::{RuntimeError, trap::TrapReason},
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding},
        bundled::{Binding, CompactBinding},
        scalar::NativeScalar,
        types::Type,
    },
};

#[cfg(test)]
mod tests;

pub struct ScalarBinding {
    legacy: NativeBinding,
    compact: CompactBinding,
}

impl ScalarBinding {
    pub fn method(self, header: &str, name: &str) -> Binding {
        Binding::method(
            header,
            name,
            PendingBinding::implementation_send(self.legacy),
        )
        .with_compact(self.compact)
    }
}

pub fn unary<A: NativeScalar, R: NativeScalar>(operation: fn(A) -> R) -> ScalarBinding {
    unary_fallible(move |arg| Ok(operation(arg)))
}

pub fn binary<T: NativeScalar, A: NativeScalar>(operation: fn(T, A) -> T) -> ScalarBinding {
    binary_fallible(move |left, right| Ok(operation(left, right)))
}

macro_rules! bind {
    ($bind:ident; $($ty:ident $arg:ident $index:literal),+) => {
        pub(crate) fn $bind<R: NativeScalar, $($ty: NativeScalar),+>(
            operation: impl Fn($($ty),+) -> Result<R, &'static str> + Copy + Send + Sync + 'static,
        ) -> ScalarBinding {
            let params = [$($ty::abi_type()),+];
            let result = R::abi_type();
            let legacy = NativeBinding::new(
                params.map(|ty| Codec::Exact(Type::scalar(ty))),
                Codec::Exact(Type::scalar(result)),
                move |cx| {
                    $(let $arg = $ty::decode(cx.argument($index)?)?;)+
                    operation($($arg),+).map(NativeScalar::encode)
                        .map_err(|message| RuntimeError::from(TrapReason::Provider(message.into())))
                },
            );
            let compact = CompactBinding::scalars(params, result, move |[$($arg),+]| {
                $(let $arg = $ty::from_bank($arg).ok_or("invalid scalar carrier")?;)+
                operation($($arg),+).map(R::into_bank)
            });
            ScalarBinding { legacy, compact }
        }
    };
}

bind!(unary_fallible; A arg 0);
bind!(binary_fallible; A lhs 0, B rhs 1);
bind!(ternary; A first 0, B second 1, C third 2);
