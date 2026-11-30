//! Unicode scalar construction and conversions, independent of numeric policies.
use crate::{
    foundation::{
        Entry, default_impl, enumeration,
        enumerations::value::{self as enums, EnumSymbols},
        interface, override_entry,
    },
    source::Binding,
};
use kagari_runtime::{
    native::{
        assembly::{
            authoring::PendingBinding,
            draft::{ModuleDraft, TraitImplementation},
        },
        binding::{Codec, NativeBinding, NativeResult},
        context::NativeCall,
        scalar::NativeScalar,
        types::Type,
    },
    value::view::ValueView,
};
use kagari_types::scalar::BuiltinType;

const CONVERSIONS: [(&str, BuiltinType, Entry, &str); 2] = [
    (
        "u32",
        BuiltinType::U32,
        to_u32,
        "Return the Unicode scalar value as u32.",
    ),
    (
        "String",
        BuiltinType::String,
        to_string,
        "Encode the character as an immutable UTF-8 String.",
    ),
];

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.push(Binding::method(
        "impl Default for char",
        "default",
        PendingBinding::implementation_send(default_binding()),
    ));
    for (receiver, target, callback, _) in CONVERSIONS {
        bindings.push(Binding::method(
            format!("impl From<char> for {receiver}"),
            "from",
            from_char_binding(Type::scalar(target), callback),
        ));
    }
    bindings.push(Binding::method(
        "impl TryFrom<u32> for char",
        "try_from",
        try_from_binding(),
    ));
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

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    let character = Type::scalar(BuiltinType::Char);
    default_impl(
        module,
        character.clone(),
        default_binding(),
        "Return the NUL Unicode scalar U+0000.",
    )?;
    let from = interface(module, "From", 1)?;
    for (_, target, callback, documentation) in CONVERSIONS {
        let target = Type::scalar(target);
        let entry = override_entry(
            module,
            &from,
            "from",
            0,
            from_char_binding(target.clone(), callback),
        )?
        .documentation(documentation);
        module.trait_implementation_with(0, |_| {
            Ok(TraitImplementation {
                receiver: target,
                interface: from.apply([character.clone()])?,
                bounds: vec![],
                bindings: vec![],
            }
            .with_overrides([entry]))
        })?;
    }
    let conversion = interface(module, "TryFrom", 1)?;
    let error = module.reference_associated_type(&conversion, "Error", 0)?;
    let error_type = enumeration(module, "CharTryFromError")?.apply([])?;
    let applied = error.bind(
        conversion.apply([Type::scalar(BuiltinType::U32)])?,
        error_type,
    )?;
    let entry = override_entry(
        module,
        &conversion,
        "try_from",
        0,
        try_from_binding(),
    )?
    .documentation("Convert a Unicode scalar value to char. Surrogates U+D800 through U+DFFF and values above U+10FFFF return CharTryFromError::InvalidScalar.");
    module.trait_implementation_with(0, |_| {
        Ok(TraitImplementation {
            receiver: character,
            interface: applied,
            bounds: vec![],
            bindings: vec![],
        }
        .with_overrides([entry]))
    })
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

pub(super) const MODULE_DOCS: (&str, &str) = (
    "Unicode scalar values, distinct from integers. char has scalar-value equality, ordering and hashing, UTF-8 Display, escaped single-quoted Debug and a NUL default. Explicit conversions provide char to u32 or String and checked u32 to char; Into and TryInto use the corresponding forward implementations. No numeric parsing, arithmetic, aggregation or character-range iteration is provided.",
    "fn scalar(value: u32) -> Result<char, core::char::CharTryFromError> { char::try_from(value) }",
);
