//! Builtin array contracts and direct native associations belong to core::array.
pub(super) mod operations;

use self::operations as arrays;
use crate::{
    error::RuntimeError,
    native::bundled::{
        Binding, CompactBinding,
        core::{Entry, raw},
        partial_eq_requirements,
    },
};
use kagari_types::ty::{Ty, TyKind};

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (name, callback, compact) in [
        (
            "len",
            arrays::length as Entry,
            CompactBinding::array_length(),
        ),
        (
            "is_empty",
            arrays::is_empty,
            CompactBinding::array_is_empty(),
        ),
    ] {
        bindings.push(Binding::method("impl<T> [T]", name, raw(1, callback)).with_compact(compact));
    }
    bindings.push(
        Binding::method("impl<T> Index<u64> for [T]", "index", raw(2, arrays::index))
            .with_compact(CompactBinding::array_index()),
    );
    bindings.push(
        Binding::method(
            "impl<T> PartialEq for [T] where T: PartialEq",
            "eq",
            raw(2, arrays::equal),
        )
        .with_compact(CompactBinding::array_equal())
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
