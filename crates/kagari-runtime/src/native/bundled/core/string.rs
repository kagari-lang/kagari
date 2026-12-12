//! Select the exact bundled String adapters.
use crate::native::{
    binding::Operation,
    bundled::{
        Binding, CompactBinding, ModuleOperation, NativeModule, StorageBinding, string::builder,
    },
};

pub(super) fn register(bindings: &mut NativeModule) {
    bindings.storage(builder::storage());
    for cursor in StorageBinding::string_cursors() {
        bindings.storage(cursor);
    }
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
        ("repeat", CompactBinding::string_repeat()),
        ("replacen", CompactBinding::string_replacen()),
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
        ("replace", CompactBinding::string_replace()),
        ("chars", CompactBinding::string_chars()),
        ("char_indices", CompactBinding::string_char_indices()),
        ("bytes", CompactBinding::string_bytes()),
        ("lines", CompactBinding::string_lines()),
        ("split", CompactBinding::string_split()),
        (
            "split_whitespace",
            CompactBinding::string_split_whitespace(),
        ),
    ];
    bindings.extend(
        methods
            .into_iter()
            .map(|(name, adapter)| Binding::method("impl String", name, adapter)),
    );
    bindings.extend(
        builder::methods()
            .into_iter()
            .map(|(name, adapter)| Binding::method("impl StringBuilder", name, adapter)),
    );
    bindings.extend(
        [
            ("Chars", CompactBinding::string_chars_next()),
            ("CharIndices", CompactBinding::string_char_indices_next()),
            ("Bytes", CompactBinding::string_bytes_next()),
            ("Lines", CompactBinding::string_lines_next()),
            ("Split", CompactBinding::string_split_next()),
            (
                "SplitWhitespace",
                CompactBinding::string_split_whitespace_next(),
            ),
        ]
        .into_iter()
        .map(|(name, adapter)| {
            Binding::method(format!("impl Iterator for {name}"), "next", adapter)
        }),
    );
    bindings.extend([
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
