//! Unicode scalar construction and conversions, independent of numeric policies.
use crate::native::bundled::{Binding, CompactBinding, NativeModule, core::identity};
use kagari_base::identity::DefinitionKind;
use kagari_types::scalar::BuiltinType;

pub(super) fn register(bindings: &mut NativeModule) {
    bindings.method("impl char", "is_ascii", |ch: char| ch.is_ascii());
    bindings.method("impl char", "is_ascii_digit", |ch: char| {
        ch.is_ascii_digit()
    });
    bindings.method("impl char", "is_ascii_alphabetic", |ch: char| {
        ch.is_ascii_alphabetic()
    });
    bindings.method("impl char", "is_ascii_alphanumeric", |ch: char| {
        ch.is_ascii_alphanumeric()
    });
    bindings.method("impl char", "is_ascii_hexdigit", |ch: char| {
        ch.is_ascii_hexdigit()
    });
    bindings.method("impl char", "is_ascii_lowercase", |ch: char| {
        ch.is_ascii_lowercase()
    });
    bindings.method("impl char", "is_ascii_uppercase", |ch: char| {
        ch.is_ascii_uppercase()
    });
    bindings.method("impl char", "is_ascii_whitespace", |ch: char| {
        ch.is_ascii_whitespace()
    });
    bindings.method("impl char", "is_alphabetic", char::is_alphabetic);
    bindings.method("impl char", "is_alphanumeric", char::is_alphanumeric);
    bindings.method("impl char", "is_numeric", char::is_numeric);
    bindings.method("impl char", "is_whitespace", char::is_whitespace);
    bindings.method("impl char", "is_control", char::is_control);
    bindings.method("impl char", "is_lowercase", char::is_lowercase);
    bindings.method("impl char", "is_uppercase", char::is_uppercase);
    bindings.method("impl char", "len_utf8", |ch: char| ch.len_utf8() as u64);
    bindings.method("impl char", "len_utf16", |ch: char| ch.len_utf16() as u64);
    bindings.method("impl char", "to_digit", |ch: char, radix: u32| {
        if (2..=36).contains(&radix) {
            ch.to_digit(radix)
        } else {
            None
        }
    });
    bindings.method("impl char", "from_digit", |digit: u32, radix: u32| {
        if (2..=36).contains(&radix) {
            char::from_digit(digit, radix)
        } else {
            None
        }
    });
    bindings.extend([
        Binding::method(
            "impl Default for char",
            "default",
            CompactBinding::scalars([], BuiltinType::Char, |[]| Ok(0)),
        ),
        Binding::method(
            "impl From<char> for u32",
            "from",
            CompactBinding::scalars([BuiltinType::Char], BuiltinType::U32, |[value]| Ok(value)),
        ),
        Binding::method(
            "impl From<char> for String",
            "from",
            CompactBinding::char_to_string(),
        ),
        Binding::method(
            "impl TryFrom<u32> for char",
            "try_from",
            CompactBinding::try_char(identity::type_id("CharTryFromError", DefinitionKind::Enum)),
        ),
    ]);
}
