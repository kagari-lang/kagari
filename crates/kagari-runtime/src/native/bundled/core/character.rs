//! Unicode scalar construction and conversions, independent of numeric policies.
use crate::native::bundled::{Binding, CompactBinding, NativeModule, core::identity};
use kagari_base::identity::DefinitionKind;
use kagari_types::scalar::BuiltinType;

pub(super) fn register(bindings: &mut NativeModule) {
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
