//! Unicode scalar construction and conversions, independent of numeric policies.
use crate::{
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding, NativeResult},
        bundled::{
            Binding, CompactBinding,
            core::{
                Entry,
                enumerations::value::{self as enums, EnumSymbols},
                identity,
            },
        },
        context::NativeCall,
        scalar::NativeScalar,
        types::Type,
    },
    value::view::ValueView,
};
use kagari_base::identity::DefinitionKind;
use kagari_types::scalar::BuiltinType;

const CONVERSIONS: [(&str, BuiltinType, Entry); 2] = [
    ("u32", BuiltinType::U32, to_u32),
    ("String", BuiltinType::String, to_string),
];

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.push(
        Binding::method(
            "impl Default for char",
            "default",
            PendingBinding::implementation_send(default_binding()),
        )
        .with_compact(CompactBinding::scalars([], BuiltinType::Char, |[]| Ok(0))),
    );
    for (receiver, target, callback) in CONVERSIONS {
        let compact = if target == BuiltinType::String {
            CompactBinding::char_to_string()
        } else {
            CompactBinding::scalars([BuiltinType::Char], BuiltinType::U32, |[value]| Ok(value))
        };
        bindings.push(
            Binding::method(
                format!("impl From<char> for {receiver}"),
                "from",
                from_char_binding(Type::scalar(target), callback),
            )
            .with_compact(compact),
        );
    }
    bindings.push(
        Binding::method("impl TryFrom<u32> for char", "try_from", try_from_binding()).with_compact(
            CompactBinding::try_char(identity::type_id("CharTryFromError", DefinitionKind::Enum)),
        ),
    );
}

fn default_binding() -> NativeBinding {
    NativeBinding::new(
        vec![],
        Codec::Exact(Type::scalar(BuiltinType::Char)),
        |_| Ok('\0'.encode()),
    )
}

fn from_char_binding(target: Type, callback: Entry) -> PendingBinding {
    PendingBinding::implementation_send(NativeBinding::new(
        vec![Codec::Exact(Type::scalar(BuiltinType::Char))],
        Codec::Exact(target),
        callback,
    ))
}

fn try_from_binding() -> PendingBinding {
    enums::pending(
        1,
        &[enums::RESULT, ("CharTryFromError", &["InvalidScalar"])],
        try_from_u32,
    )
}

fn argument(cx: &mut NativeCall<'_>) -> NativeResult<char> {
    char::decode(cx.argument(0)?)
}

fn to_u32<'call>(cx: &mut NativeCall<'call>) -> NativeResult<ValueView<'call>> {
    Ok(u32::from(argument(cx)?).encode())
}

fn to_string<'call>(cx: &mut NativeCall<'call>) -> NativeResult<ValueView<'call>> {
    let text = argument(cx)?.to_string();
    cx.allocate_string(text)
}

fn try_from_u32<'call>(
    symbols: &EnumSymbols,
    cx: &mut NativeCall<'call>,
) -> NativeResult<ValueView<'call>> {
    let scalar = u32::decode(cx.argument(0)?)?;
    let (member, value) = match char::from_u32(scalar) {
        Some(value) => ("Ok", value.encode()),
        None => (
            "Err",
            enums::allocate(
                symbols,
                cx,
                &cx.result_type_parameter(1)?,
                "CharTryFromError",
                "InvalidScalar",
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
