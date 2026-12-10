//! Select the exact bundled String adapters.
use crate::native::bundled::{Binding, CompactBinding};

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    let methods = [
        ("len", CompactBinding::string_length()),
        ("is_empty", CompactBinding::string_is_empty()),
        ("contains", CompactBinding::string_contains()),
        ("starts_with", CompactBinding::string_starts_with()),
        ("ends_with", CompactBinding::string_ends_with()),
        ("find", CompactBinding::string_find()),
        ("slice", CompactBinding::string_slice()),
        ("trim", CompactBinding::string_trim()),
        ("trim_start", CompactBinding::string_trim_start()),
        ("trim_end", CompactBinding::string_trim_end()),
        ("replace", CompactBinding::string_replace()),
    ];
    bindings.extend(
        methods
            .into_iter()
            .map(|(name, adapter)| Binding::method("impl String", name, adapter)),
    );
    bindings.extend([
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
