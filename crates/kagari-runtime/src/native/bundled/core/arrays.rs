//! Builtin array contracts and direct Native associations belong to core::array.
use crate::{
    error::RuntimeError,
    native::{
        array::ArrayOperation,
        bundled::{Binding, NativeModule, partial_eq_requirements},
    },
};
use kagari_types::ty::{Ty, TyKind};

pub(super) fn register(bindings: &mut NativeModule) {
    bindings.extend([
        Binding::method("impl<T> [T]", "len", ArrayOperation::Length),
        Binding::method("impl<T> [T]", "is_empty", ArrayOperation::IsEmpty),
        Binding::method("impl<T> Index<u64> for [T]", "index", ArrayOperation::Index),
        Binding::method(
            "impl<T> PartialEq for [T] where T: PartialEq",
            "eq",
            ArrayOperation::Equal,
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
