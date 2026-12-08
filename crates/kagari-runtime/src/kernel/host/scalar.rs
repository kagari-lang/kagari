use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

// Kept in this private module so linked adapters cannot invent a scalar identity
// or bypass canonical decoding with their own implementation.
pub(in crate::kernel) trait HostScalar: Sized + 'static {
    const TYPE: BuiltinType;

    fn encode(self) -> u64;

    fn decode(bits: u64) -> Option<Self>;
}

macro_rules! integers {
    ($wide:ty; $($rust:ty => $builtin:ident),+ $(,)?) => {
        $(
            impl HostScalar for $rust {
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

impl HostScalar for () {
    const TYPE: BuiltinType = BuiltinType::Unit;

    fn encode(self) -> u64 {
        0
    }

    fn decode(bits: u64) -> Option<Self> {
        (bits == 0).then_some(())
    }
}

impl HostScalar for bool {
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

impl HostScalar for char {
    const TYPE: BuiltinType = BuiltinType::Char;

    fn encode(self) -> u64 {
        u64::from(u32::from(self))
    }

    fn decode(bits: u64) -> Option<Self> {
        u32::try_from(bits).ok().and_then(char::from_u32)
    }
}

impl HostScalar for f32 {
    const TYPE: BuiltinType = BuiltinType::F32;

    fn encode(self) -> u64 {
        u64::from(self.to_bits())
    }

    fn decode(bits: u64) -> Option<Self> {
        u32::try_from(bits).ok().map(Self::from_bits)
    }
}

impl HostScalar for f64 {
    const TYPE: BuiltinType = BuiltinType::F64;

    fn encode(self) -> u64 {
        self.to_bits()
    }

    fn decode(bits: u64) -> Option<Self> {
        Some(Self::from_bits(bits))
    }
}

pub(super) fn supported(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(ty) if !matches!(ty, BuiltinType::Never | BuiltinType::String))
}
