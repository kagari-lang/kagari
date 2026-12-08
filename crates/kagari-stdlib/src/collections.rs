//! Bind the authored collection comparison and Debug contracts.

use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::{NativeBinding, NativeResult},
        bundled::{
            Binding, CompactBinding,
            collections::{self as comparison, Shape},
            partial_eq_requirements,
        },
        interfaces::Interface,
    },
};

const COMPARISONS: [(&str, Shape, usize); 3] = [
    ("list", Shape::List, 1),
    ("set", Shape::Set, 1),
    ("map", Shape::Map, 2),
];

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (family, shape, arity) in COMPARISONS {
        bindings.push(
            Binding::function(
                format!("{family}_content_equal"),
                PendingBinding::implementation_with_send(move |view| {
                    comparison::binding(shape, view.declaration())
                }),
            )
            .with_compact(CompactBinding::collection_equality(shape))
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
            bindings.push(
                Binding::method(
                    format!("impl<{parameters}> Debug for {name}<{parameters}>"),
                    "debug",
                    PendingBinding::implementation_with_send(debug_binding),
                )
                .with_compact(CompactBinding::collection_debug(shape, mutable)),
            );
        }
    }
}

fn debug_binding(view: &SealedPreparation<'_>) -> NativeResult<NativeBinding> {
    Ok(NativeBinding::declared(
        view.declaration(),
        |cx, (value,): (Interface,)| value.debug_preview(cx),
    ))
}
