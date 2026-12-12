//! Integer powers use Rust's integer policy at each exact width.
use crate::native::bundled::Binding;

macro_rules! powers {
    ($($integer:ident),+ $(,)?) => {
        pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
            $(
                let header = concat!("impl ", stringify!($integer));
                bindings.extend([
                    Binding::method(header, "checked_pow", $integer::checked_pow),
                    Binding::method(header, "wrapping_pow", $integer::wrapping_pow),
                    Binding::method(header, "saturating_pow", $integer::saturating_pow),
                ]);
            )+
        }
    };
}

powers!(i8, i16, i32, i64, u8, u16, u32, u64);
