//! Rust implementations selected by the authored standard provider declarations.
pub(crate) mod arrays;
pub(crate) mod character;
pub(crate) mod comparison;
pub(crate) mod enumerations;
pub(crate) mod numeric;
pub(crate) mod string;
pub(crate) mod tasks;

use kagari_runtime::{
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding, NativeResult},
        context::NativeCall,
    },
    value::view::ValueView,
};

type Entry = for<'call> fn(&mut NativeCall<'call>) -> NativeResult<ValueView<'call>>;

fn raw(arguments: usize, entry: Entry) -> PendingBinding {
    PendingBinding::implementation_send(NativeBinding::new(
        vec![Codec::Value; arguments],
        Codec::Value,
        entry,
    ))
}
