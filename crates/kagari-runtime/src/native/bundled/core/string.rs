//! Select the exact bundled String adapters.
use crate::native::{
    binding::Operation,
    bundled::{Binding, CompactBinding, ModuleOperation, NativeModule},
};

pub(super) fn register(bindings: &mut NativeModule) {
    let methods = [
        ("len", Operation::string_length().into_binding()),
        ("is_empty", CompactBinding::string_is_empty()),
        ("contains", CompactBinding::string_contains()),
        ("starts_with", CompactBinding::string_starts_with()),
        ("ends_with", CompactBinding::string_ends_with()),
        ("find", CompactBinding::string_find()),
        ("rfind", CompactBinding::string_rfind()),
        ("get_slice", CompactBinding::string_get_slice()),
        (
            "is_char_boundary",
            CompactBinding::string_is_char_boundary(),
        ),
        ("char_count", CompactBinding::string_char_count()),
        ("from_char", CompactBinding::char_to_string()),
        (
            "to_lowercase",
            CompactBinding::string_case::<false, false>(),
        ),
        ("to_uppercase", CompactBinding::string_case::<true, false>()),
        (
            "to_ascii_lowercase",
            CompactBinding::string_case::<false, true>(),
        ),
        (
            "to_ascii_uppercase",
            CompactBinding::string_case::<true, true>(),
        ),
        ("slice", CompactBinding::string_slice()),
        ("trim", CompactBinding::string_trim()),
        ("trim_start", CompactBinding::string_trim_start()),
        ("trim_end", CompactBinding::string_trim_end()),
    ];
    bindings.extend(
        methods
            .into_iter()
            .map(|(name, adapter)| Binding::method("impl String", name, adapter)),
    );
    bindings.extend([
        Binding::function("byte_at", CompactBinding::string_byte_at()),
        Binding::function("char_at", CompactBinding::string_char_at()),
        Binding::function("char_width", CompactBinding::string_char_width()),
        Binding::function("char_byte", CompactBinding::string_char_byte()),
        Binding::function("find_from", CompactBinding::string_find_from()),
        Binding::function("word_start", CompactBinding::string_word_start()),
        Binding::function("word_end", CompactBinding::string_word_end()),
        Binding::function("string_capacity", CompactBinding::string_capacity()),
        Binding::function("repeat_len", CompactBinding::string_repeat_len()),
        Binding::function("utf8_error", CompactBinding::string_utf8_error()),
        Binding::function("copy_utf8", CompactBinding::string_copy_utf8()),
        Binding::method(
            "impl Default for String",
            "default",
            CompactBinding::string_default(),
        ),
        Binding::method("impl Ord for String", "cmp", CompactBinding::string_cmp()),
        Binding::method(
            "impl PartialOrd for String",
            "partial_cmp",
            CompactBinding::string_partial_cmp(),
        ),
    ]);
}
