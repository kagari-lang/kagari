//! Numeric parsing and checked conversions.
use crate::native::bundled::{
    CompactBinding,
    core::{
        enumerations::value::{self as enums, EnumSymbols},
        identity,
    },
};
use crate::{
    error::RuntimeError,
    native::{
        assembly::authoring::PendingBinding, binding::NativeResult, context::NativeCall,
        scalar::NativeScalar,
    },
    numeric,
    value::view::ValueView,
};
use kagari_base::identity::DefinitionKind;
use kagari_exec::abi::representation::builtin_representation;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::num::{IntErrorKind, ParseIntError};

pub(super) fn from_str_binding() -> PendingBinding {
    enums::pending(1, &[enums::RESULT, enums::PARSE_ERROR], from_str)
}

pub(super) fn try_from_binding() -> PendingBinding {
    enums::pending(1, &[enums::RESULT, enums::CONVERSION_ERROR], try_from)
}

pub(super) fn from_str_compact(target: BuiltinType) -> CompactBinding {
    CompactBinding::parse_scalar(
        target,
        identity::type_id("ParseError", DefinitionKind::Enum),
        enums::PARSE_ERROR.1,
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

fn invalid() -> RuntimeError {
    RuntimeError::module_validation("foundation construction contract")
}

fn result_item(cx: &NativeCall<'_>) -> NativeResult<BuiltinType> {
    let TyKind::Enum(nominal) = cx.result_type().kind() else {
        return Err(invalid());
    };
    let args = &nominal.arguments;
    let Some(TyKind::Builtin(target)) = (args.first()).map(Ty::kind) else {
        return Err(invalid());
    };
    Ok(*target)
}

pub(crate) fn from_str<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
) -> NativeResult<ValueView<'call>> {
    let text = cx.argument(0)?;
    let kind = result_item(cx)?;
    let parsed = cx.read_strings(&[text], |[text]| parse(kind, text))??;
    result(
        symbols,
        cx,
        parsed.map_err(|error| enums::PARSE_ERROR.1[usize::from(error)]),
        "ParseError",
    )
}

fn result<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
    value: Result<ValueView<'call>, &str>,
    error_type: &str,
) -> NativeResult<ValueView<'call>> {
    let (member, value) = match value {
        Ok(value) => ("Ok", value),
        Err(member) => (
            "Err",
            enums::allocate(
                symbols,
                cx,
                &cx.result_type_parameter(1)?,
                error_type,
                member,
                &[],
            )?,
        ),
    };
    enums::allocate(
        symbols,
        cx,
        &cx.result_type_argument()?,
        "Result",
        member,
        &[value],
    )
}

pub(crate) fn try_from<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
) -> NativeResult<ValueView<'call>> {
    let TyKind::Builtin(source) = cx.argument_type(0)?.kind() else {
        return Err(invalid());
    };
    let converted = numeric::checked_convert(*source, result_item(cx)?, cx.argument(0)?)?;
    result(
        symbols,
        cx,
        converted.ok_or("OutOfRange"),
        "TryFromIntError",
    )
}

fn integer_error(error: ParseIntError) -> u16 {
    match error.kind() {
        IntErrorKind::Empty => 0,
        IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => 2,
        _ => 1,
    }
}

fn parse<'call>(target: BuiltinType, text: &str) -> NativeResult<Result<ValueView<'call>, u16>> {
    match parse_bits(target, text).ok_or_else(invalid)? {
        Ok(bits) => Ok(Ok(
            numeric::decode(builtin_representation(target), bits).ok_or_else(invalid)?
        )),
        Err(error) => Ok(Err(error)),
    }
}

fn parse_bits(target: BuiltinType, text: &str) -> Option<Result<u64, u16>> {
    fn bank<T: NativeScalar>(value: T) -> u64 {
        value.into_bank()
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
    use super::parse;
    use crate::native::scalar::NativeScalar;
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn parsing_preserves_fixed_width_integer_boundaries() {
        for (kind, text, expected) in [
            (BuiltinType::U64, "4294967296", (1u64 << 32).encode()),
            (BuiltinType::U64, "18446744073709551615", u64::MAX.encode()),
            (BuiltinType::I64, "-9223372036854775808", i64::MIN.encode()),
            (BuiltinType::I64, "9223372036854775807", i64::MAX.encode()),
        ] {
            let actual = parse(kind, text).unwrap().unwrap();
            if kind == BuiltinType::U64 {
                assert_eq!(actual.as_u64(), expected.as_u64());
            } else {
                assert_eq!(actual.as_i64(), expected.as_i64());
            }
        }
        for (kind, text) in [
            (BuiltinType::U64, "18446744073709551616"),
            (BuiltinType::I64, "-9223372036854775809"),
            (BuiltinType::I64, "9223372036854775808"),
        ] {
            assert_eq!(parse(kind, text).unwrap().unwrap_err(), 2);
        }
    }
}
