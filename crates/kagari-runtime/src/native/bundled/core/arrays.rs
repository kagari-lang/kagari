//! Builtin array contracts and direct Native associations belong to core::array.
use crate::{
    error::RuntimeError,
    native::bundled::{Binding, CompactBinding, NativeModule, partial_eq_requirements},
};
use kagari_types::ty::{Ty, TyKind};

pub(super) fn register(bindings: &mut NativeModule) {
    bindings.extend([
        Binding::method("impl<T> [T]", "len", CompactBinding::array_length()),
        Binding::method("impl<T> [T]", "is_empty", CompactBinding::array_is_empty()),
        Binding::method(
            "impl<T> Index<u64> for [T]",
            "index",
            CompactBinding::array_index(),
        ),
        Binding::method(
            "impl<T> PartialEq for [T] where T: PartialEq",
            "eq",
            CompactBinding::array_equal(),
        )
        .with_requirements(|signature, catalog| {
            let Some(TyKind::Array(element)) = signature
                .params
                .first()
                .map(|parameter| &parameter.ty)
                .map(Ty::kind)
            else {
                return Err(RuntimeError::metadata_conflict("array equality receiver"));
            };
            partial_eq_requirements(catalog, vec![element.as_ref().clone()])
        }),
    ]);
}
