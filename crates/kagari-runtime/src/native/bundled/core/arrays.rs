//! Builtin array contracts and direct native associations belong to core::array.
pub(super) mod operations;

use self::operations as arrays;
use crate::{
    error::RuntimeError,
    native::bundled::{
        Binding,
        core::{Entry, raw},
        partial_eq_requirements,
    },
};
use kagari_types::ty::{Ty, TyKind};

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
            let Some(TyKind::Array(element)) =
                (signature.params.first().map(|param| &param.ty)).map(Ty::kind)
            else {
                return Err(RuntimeError::metadata_conflict("array equality receiver"));
            };
            partial_eq_requirements(catalog, vec![element.as_ref().clone()])
        }),
    );
}
