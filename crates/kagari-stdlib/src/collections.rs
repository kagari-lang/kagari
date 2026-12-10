//! Bind the authored collection storage, comparison, and Debug contracts.

mod hash;
mod vec;

use kagari_runtime::{
    error::RuntimeError,
    native::bundled::{
        Binding, CompactBinding, StorageBinding, collections::Shape, partial_eq_requirements,
    },
};

const COMPARISONS: [(&str, Shape, usize); 3] = [
    ("list", Shape::List, 1),
    ("set", Shape::Set, 1),
    ("map", Shape::Map, 2),
];

pub(crate) fn storage() -> Vec<StorageBinding> {
    let [map, set] = hash::storage();
    vec![vec::storage(), map, set]
}

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    vec::source_bindings(bindings);
    hash::source_bindings(bindings);
    for (family, shape, arity) in COMPARISONS {
        bindings.push(
            Binding::function(
                format!("{family}_content_equal"),
                CompactBinding::collection_equality(shape),
            )
            .with_requirements(move |signature, catalog| {
                let parameters = &signature.generic_params;
                if parameters.len() != arity {
                    return Err(RuntimeError::metadata_conflict(
                        "collection comparison parameters",
                    ));
                }
                // The callbacks consume the key/element comparison first, then the map value.
                let receivers = parameters
                    .iter()
                    .map(|parameter| parameter.as_type())
                    .collect();
                partial_eq_requirements(catalog, receivers)
            }),
        );
    }
    for (_, shape, arity) in COMPARISONS {
        let parameters = if arity == 2 { "K, V" } else { "T" };
        for mutable in [false, true] {
            let name = shape.interface_name(mutable);
            bindings.push(Binding::method(
                format!("impl<{parameters}> Debug for {name}<{parameters}>"),
                "debug",
                CompactBinding::collection_debug(shape, mutable),
            ));
        }
    }
}
