//! Builtin array contracts and direct native associations belong to core::array.
pub(super) mod operations;

use crate::{
    foundation::{Entry, comparison::partial_eq_requirements, raw},
    source::Binding,
};
use kagari_runtime::error::RuntimeError;
use kagari_types::ty::Ty;

use self::operations as arrays;

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (name, callback) in [
        ("len", arrays::length as Entry),
        ("is_empty", arrays::is_empty),
    ] {
        bindings.push(Binding::method("impl<T> [T]", name, raw(1, callback)));
    }
    bindings.push(Binding::method(
        "impl<T> Index<u64> for [T]",
        "index",
        raw(2, arrays::index),
    ));
    bindings.push(
        Binding::method(
            "impl<T> PartialEq for [T] where T: PartialEq",
            "eq",
            raw(2, arrays::equal),
        )
        .with_requirements(|signature, catalog| {
            let Some(Ty::Array(element)) =
                signature.records().params.first().map(|param| &param.ty)
            else {
                return Err(RuntimeError::metadata_conflict("array equality receiver"));
            };
            partial_eq_requirements(
                signature.definitions(),
                catalog,
                vec![element.as_ref().clone()],
            )
        }),
    );
}
