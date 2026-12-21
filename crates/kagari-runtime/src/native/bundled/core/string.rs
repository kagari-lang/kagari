//! Select the exact bundled String adapters.
use crate::native::{
    binding::Operation,
    bundled::{Binding, CompactBinding, ModuleOperation, NativeModule},
};
use kagari_exec::jit::text::TextQuery;

pub(super) fn register(bindings: &mut NativeModule) {
    let methods = [
        ("len", Operation::string_length().into_binding()),
        ("is_empty", Operation::text(TextQuery::Empty).into_binding()),
        ("contains", CompactBinding::string_contains()),
        (
            "starts_with",
            Operation::text(TextQuery::StartsWith).into_binding(),
        ),
        (
            "ends_with",
            Operation::text(TextQuery::EndsWith).into_binding(),
        ),
        ("find", CompactBinding::string_find()),
        ("rfind", CompactBinding::string_rfind()),
        ("get_slice", CompactBinding::string_get_slice()),
        (
            "is_char_boundary",
            Operation::text(TextQuery::Boundary).into_binding(),
        ),
        (
            "char_count",
            Operation::text(TextQuery::Count).into_binding(),
        ),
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
        Binding::function("byte_at", Operation::text(TextQuery::Byte).into_binding()),
        Binding::function("char_at", Operation::text(TextQuery::Char).into_binding()),
        Binding::function("write_text", CompactBinding::write_text()),
        Binding::function("write_char", CompactBinding::write_char()),
        Binding::function("copy_prefix", CompactBinding::copy_prefix()),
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
