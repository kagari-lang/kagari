//! Unicode scalar construction and conversions, independent of numeric policies.
use crate::native::{
    binding::Operation,
    bundled::{Binding, CompactBinding, NativeModule, core::identity},
};
use kagari_base::identity::DefinitionKind;
use kagari_exec::jit::text::CharQuery;

// Evaluate the standard predicates at compile time. The adapter supplies
// the set itself, so neither backend needs a predicate or method table.
macro_rules! ascii_sets {
    ($bindings:ident, $($predicate:ident),+) => {
        $({
            const SET: [u64; 2] = {
                let mut words = [0u64; 2];
                let mut i = 0;
                while i < 128 {
                    if (i as u8 as char).$predicate() {
                        words[i / 64] |= 1 << (i % 64);
                    }
                    i += 1;
                }
                words
            };
            $bindings.method("impl char", stringify!($predicate), Operation::character(CharQuery::Ascii(&SET)));
        })+
    };
}

pub(super) fn register(bindings: &mut NativeModule) {
    ascii_sets!(
        bindings,
        is_ascii,
        is_ascii_digit,
        is_ascii_alphabetic,
        is_ascii_alphanumeric,
        is_ascii_hexdigit,
        is_ascii_lowercase,
        is_ascii_uppercase,
        is_ascii_whitespace
    );
    bindings.method("impl char", "is_alphabetic", char::is_alphabetic);
    bindings.method("impl char", "is_alphanumeric", char::is_alphanumeric);
    bindings.method("impl char", "is_numeric", char::is_numeric);
    bindings.method("impl char", "is_whitespace", char::is_whitespace);
    bindings.method("impl char", "is_control", char::is_control);
    bindings.method("impl char", "is_lowercase", char::is_lowercase);
    bindings.method("impl char", "is_uppercase", char::is_uppercase);
    bindings.method(
        "impl char",
        "len_utf8",
        Operation::character(CharQuery::Utf8),
    );
    bindings.method(
        "impl char",
        "len_utf16",
        Operation::character(CharQuery::Utf16),
    );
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
            "impl From<char> for u32",
            "from",
            Operation::character(CharQuery::Code),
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
