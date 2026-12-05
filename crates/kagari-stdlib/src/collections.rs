//! Collection comparison contracts bind the shared algorithms by semantic operation.
pub(super) mod operations;
use crate::collections::operations::{self as comparison, Shape};
use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::{NativeBinding, NativeResult},
        bundled::{Binding, partial_eq_requirements},
        interfaces::Interface,
    },
};

const COMPARISONS: [(&str, Shape, usize); 3] = [
    ("list", Shape::List, 1),
    ("set", Shape::Set, 1),
    ("map", Shape::Map, 2),
];

const DEBUG_INTERFACES: [(&str, &[&str]); 6] = [
    ("List", &["T"]),
    ("MutableList", &["T"]),
    ("Set", &["T"]),
    ("MutableSet", &["T"]),
    ("Map", &["K", "V"]),
    ("MutableMap", &["K", "V"]),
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
    for (name, parameters) in DEBUG_INTERFACES {
        let parameters = parameters.join(", ");
        bindings.push(Binding::method(
            format!("impl<{parameters}> Debug for {name}<{parameters}>"),
            "debug",
            PendingBinding::implementation_with_send(debug_binding),
        ));
    }
}

fn debug_binding(view: &SealedPreparation<'_>) -> NativeResult<NativeBinding> {
    Ok(NativeBinding::declared(
        view.declaration(),
        |cx, (value,): (Interface,)| value.debug_preview(cx),
    ))
}
