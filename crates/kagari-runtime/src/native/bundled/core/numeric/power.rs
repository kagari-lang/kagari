//! Integer powers use Rust's integer policy at each exact width.
use std::marker::PhantomData;

use crate::{
    native::{
        binding::{NativeFault, NativeFn},
        bundled::{Binding, CompactBinding, scalars::binary},
    },
    vm::native::NativeCtx,
};

struct CheckedPow<T>(PhantomData<T>);

macro_rules! powers {
    ($($integer:ident),+ $(,)?) => {
        $(
            impl NativeFn for CheckedPow<$integer> {
                type Args = ($integer, u32);
                type Output = Option<$integer>;

                fn call(
                    _: &mut NativeCtx<'_, '_>,
                    (value, exponent): Self::Args,
                ) -> Result<Self::Output, NativeFault> {
                    Ok(value.checked_pow(exponent))
                }
            }
        )+

        pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
            $(
                let header = concat!("impl ", stringify!($integer));
                bindings.extend([
                    Binding::method(header, "checked_pow", CompactBinding::typed::<CheckedPow<$integer>>()),
                    binary($integer::wrapping_pow).method(header, "wrapping_pow"),
                    binary($integer::saturating_pow).method(header, "saturating_pow"),
                ]);
            )+
        }
    };
}

powers!(i8, i16, i32, i64, u8, u16, u32, u64);
