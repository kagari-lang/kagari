//! Use Serde's JSON codecs through the bundled Std Native registration.
mod parse;
mod write;

use kagari_runtime::{
    compact::GenericParam,
    native::bundled::{Binding, CompactBinding, scalars::unary},
};
use kagari_types::scalar::BuiltinType;

use self::{parse::Parse, write::WriteJson};
use crate::portable::JsonLimits;
const BOOL: GenericParam = GenericParam::Builtin(BuiltinType::Bool);
const STRING: GenericParam = GenericParam::Builtin(BuiltinType::String);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const T: GenericParam = GenericParam::TypeParam(0);

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>, limits: JsonLimits) {
    let byte_limit = move |output: bool| {
        (if output {
            limits.max_output_bytes
        } else {
            limits.max_input_bytes
        })
        .unwrap_or(u64::MAX)
    };
    bindings.extend([
        unary(byte_limit).function("byte_limit"),
        Binding::function("parse_native", CompactBinding::generic::<Parse>()),
        Binding::function("stringify_native", CompactBinding::generic::<WriteJson>()),
    ]);
}
