use crate::{
    api::runtime::conversion::{CallArgument, CallResult},
    vm::conversion::element::{Read, Write},
};

use kagari_exec::heap::ArrayKind;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

/// A Rust scalar with an exact Compact value type and bank representation.
pub trait Scalar:
    sealed::Sealed + for<'a> CallArgument<Given<'a> = Self> + CallResult + Sized + 'static
{
    const TYPE: BuiltinType;

    fn encode(self) -> u64;

    fn decode(bits: u64) -> Option<Self>;
}

/// A fixed-width integer or float with an identical representation in
/// Rust and in a dense Script array. Sealed by `Scalar`.
#[allow(
    private_bounds,
    reason = "dense elements also support the sealed owned conversion"
)]
pub trait ArrayElement: Scalar + Read + Write {
    #[doc(hidden)]
    const KIND: ArrayKind;
}

macro_rules! integers {
    ($wide:ty; $($rust:ty => $builtin:ident),+ $(,)?) => {
        $(
            impl sealed::Sealed for $rust {}

            impl ArrayElement for $rust {
                const KIND: ArrayKind = ArrayKind::$builtin;
            }

            impl Scalar for $rust {
                const TYPE: BuiltinType = BuiltinType::$builtin;

                fn encode(self) -> u64 {
                    self as u64
                }

                fn decode(bits: u64) -> Option<Self> {
                    Self::try_from(bits as $wide).ok()
                }
            }
        )+
    };
}

integers!(i64; i8 => I8, i16 => I16, i32 => I32, i64 => I64);
integers!(u64; u8 => U8, u16 => U16, u32 => U32, u64 => U64);

impl Scalar for () {
    const TYPE: BuiltinType = BuiltinType::Unit;

    fn encode(self) -> u64 {
        0
    }

    fn decode(bits: u64) -> Option<Self> {
        (bits == 0).then_some(())
    }
}

impl Scalar for bool {
    const TYPE: BuiltinType = BuiltinType::Bool;

    fn encode(self) -> u64 {
        u64::from(self)
    }

    fn decode(bits: u64) -> Option<Self> {
        match bits {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Scalar for char {
    const TYPE: BuiltinType = BuiltinType::Char;

    fn encode(self) -> u64 {
        u64::from(u32::from(self))
    }

    fn decode(bits: u64) -> Option<Self> {
        u32::try_from(bits).ok().and_then(char::from_u32)
    }
}

impl ArrayElement for f32 {
    const KIND: ArrayKind = ArrayKind::F32;
}

impl Scalar for f32 {
    const TYPE: BuiltinType = BuiltinType::F32;

    fn encode(self) -> u64 {
        u64::from(self.to_bits())
    }

    fn decode(bits: u64) -> Option<Self> {
        u32::try_from(bits).ok().map(Self::from_bits)
    }
}

impl ArrayElement for f64 {
    const KIND: ArrayKind = ArrayKind::F64;
}

impl Scalar for f64 {
    const TYPE: BuiltinType = BuiltinType::F64;

    fn encode(self) -> u64 {
        self.to_bits()
    }

    fn decode(bits: u64) -> Option<Self> {
        Some(Self::from_bits(bits))
    }
}

mod sealed {
    pub trait Sealed {}

    impl Sealed for () {}

    impl Sealed for bool {}

    impl Sealed for char {}

    impl Sealed for f32 {}

    impl Sealed for f64 {}
}

pub(super) fn supported(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(ty) if !matches!(ty, BuiltinType::Never | BuiltinType::String))
}
