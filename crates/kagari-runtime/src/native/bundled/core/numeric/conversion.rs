//! Numeric parsing and checked conversions.
use std::num::{IntErrorKind, ParseIntError};

use kagari_base::identity::DefinitionKind;
use kagari_types::scalar::BuiltinType;

use crate::{
    native::bundled::{CompactBinding, core::identity},
    scalar::Scalar,
};

const PARSE_ERROR_VARIANTS: &[&str] = &[
    "Empty",
    "InvalidDigit",
    "OutOfRange",
    "InvalidRadix",
    "InvalidSyntax",
];

pub(super) fn from_str_compact(target: BuiltinType) -> CompactBinding {
    CompactBinding::parse_scalar(
        target,
        identity::type_id("ParseError", DefinitionKind::Enum),
        PARSE_ERROR_VARIANTS,
        move |text| parse_bits(target, text).expect("installed numeric parse target"),
    )
}

pub(super) fn try_from_compact(source: BuiltinType, target: BuiltinType) -> CompactBinding {
    CompactBinding::try_integer(
        source,
        target,
        identity::type_id("TryFromIntError", DefinitionKind::Enum),
    )
}

fn integer_error(error: ParseIntError) -> u16 {
    match error.kind() {
        IntErrorKind::Empty => 0,
        IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => 2,
        _ => 1,
    }
}

fn parse_bits(target: BuiltinType, text: &str) -> Option<Result<u64, u16>> {
    fn bank<T: Scalar>(value: T) -> u64 {
        value.encode()
    }

    macro_rules! integers {
        ($($kind:ident: $rust:ty),+) => {
            match target {
                $(BuiltinType::$kind => Some(text.parse::<$rust>().map(bank).map_err(integer_error)),)+
                BuiltinType::F32 => Some(text.parse::<f32>().map(bank).map_err(|_| if text.is_empty() {0} else {4})),
                BuiltinType::F64 => Some(text.parse::<f64>().map(bank).map_err(|_| if text.is_empty() {0} else {4})),
                BuiltinType::Bool => Some(text.parse::<bool>().map(bank).map_err(|_| if text.is_empty() {0} else {4})),
                _ => None,
            }
        };
    }

    integers!(I8:i8,I16:i16,I32:i32,I64:i64,U8:u8,U16:u16,U32:u32,U64:u64)
}

#[cfg(test)]
mod tests {
    use super::parse_bits;
    use crate::scalar::Scalar;
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn parsing_preserves_fixed_width_integer_boundaries() {
        for (kind, text, expected) in [
            (BuiltinType::U64, "4294967296", (1u64 << 32).encode()),
            (BuiltinType::U64, "18446744073709551615", u64::MAX.encode()),
            (BuiltinType::I64, "-9223372036854775808", i64::MIN.encode()),
            (BuiltinType::I64, "9223372036854775807", i64::MAX.encode()),
        ] {
            assert_eq!(parse_bits(kind, text), Some(Ok(expected)));
        }
        for (kind, text) in [
            (BuiltinType::U64, "18446744073709551616"),
            (BuiltinType::I64, "-9223372036854775809"),
            (BuiltinType::I64, "9223372036854775808"),
        ] {
            assert_eq!(parse_bits(kind, text), Some(Err(2)));
        }
    }
}
