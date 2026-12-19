//! Width-matched integer utilities use exact scalar bindings.
use crate::{
    native::bundled::{Binding, NativeModule},
    vm::Fault,
};

macro_rules! utilities {
    ($($integer:ident),+ $(,)?) => {
        pub(super) fn register(bindings: &mut NativeModule) {
            $(
                let header = concat!("impl ", stringify!($integer));
                bindings.extend([
                    Binding::method(header, "min", $integer::min),
                    Binding::method(header, "max", $integer::max),
                    Binding::method(header, "clamp", |value: $integer, min: $integer, max: $integer| {
                        if min > max {
                            return Err(Fault::InvalidClampBounds.into());
                        }
                        Ok(value.clamp(min, max))
                    }),
                    Binding::method(header, "checked_pow", $integer::checked_pow),
                    Binding::method(header, "wrapping_pow", $integer::wrapping_pow),
                    Binding::method(header, "saturating_pow", $integer::saturating_pow),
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
