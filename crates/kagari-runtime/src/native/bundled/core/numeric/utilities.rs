//! Width-matched utilities with scalar range selection.
use crate::{
    native::{
        binding::Operation,
        bundled::{Binding, NativeModule},
    },
    scalar::Scalar,
};
use kagari_exec::numeric_exec::method::NumericMethod;

macro_rules! utilities {
    ($($integer:ident),+ $(,)?) => {
        pub(super) fn register(bindings: &mut NativeModule) {
            $(
                let header = concat!("impl ", stringify!($integer));
                bindings.extend([
                    Binding::method(header, "min", Operation::numeric(NumericMethod::Min($integer::TYPE))),
                    Binding::method(header, "max", Operation::numeric(NumericMethod::Max($integer::TYPE))),
                    Binding::method(header, "clamp", Operation::numeric(NumericMethod::Clamp($integer::TYPE))),
                    Binding::method(header, "checked_pow", $integer::checked_pow),
                    Binding::method(header, "wrapping_pow", $integer::wrapping_pow),
                    Binding::method(header, "saturating_pow", $integer::saturating_pow),
                    Binding::method(header, "count_ones", $integer::count_ones),
                    Binding::method(header, "leading_zeros", $integer::leading_zeros),
                    Binding::method(header, "trailing_zeros", $integer::trailing_zeros),
                ]);
            )+
            bindings.extend([
                Binding::method("impl i8", "checked_abs", i8::checked_abs),
                Binding::method("impl i16", "checked_abs", i16::checked_abs),
                Binding::method("impl i32", "checked_abs", i32::checked_abs),
                Binding::method("impl i64", "checked_abs", i64::checked_abs),
            ]);
        }
    };
}

utilities!(i8, i16, i32, i64, u8, u16, u32, u64);
