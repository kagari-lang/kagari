//! Collection comparison contracts bind the shared algorithms by semantic operation.
pub(super) mod operations;
use crate::{
    foundation::comparison::operations::{self as comparison, Shape},
    identity,
    source::Binding,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{metadata::DefinitionMetadata, table::DefinitionTable},
};
use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::{NativeBinding, NativeResult},
        catalog::DeclarationCatalog,
        interfaces::Interface,
    },
};
use kagari_types::{
    declaration::requirement::NativeCallableRequirement,
    ty::{NominalTy, Ty},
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
                let parameters = &signature.records().generic_params;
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
                partial_eq_requirements(signature.definitions(), catalog, receivers)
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

/// Describe ordered calls to the core PartialEq member in the catalog's scope.
pub(super) fn partial_eq_requirements(
    definitions: &DefinitionTable,
    catalog: &DeclarationCatalog,
    receivers: Vec<Ty>,
) -> NativeResult<DefinitionMetadata<Vec<NativeCallableRequirement>>> {
    let cancel = CancellationToken::default();
    let context = catalog.definition_context();
    let receivers = DefinitionMetadata::checked(definitions.clone(), receivers, &cancel)
        .and_then(|receivers| receivers.import_into(context, &cancel))
        .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))?;
    let equal = catalog.trait_reference(&identity::trait_id("PartialEq"))?;
    let member = equal.method("eq")?.id();
    let interface = NominalTy {
        declaration: equal.id(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let requirements = receivers
        .into_records()
        .into_iter()
        .map(|receiver| NativeCallableRequirement {
            receiver,
            interface: interface.clone(),
            member,
            arguments: vec![],
        })
        .collect();
    DefinitionMetadata::checked(context.snapshot(), requirements, &cancel)
        .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
}

fn debug_binding(view: &SealedPreparation<'_>) -> NativeResult<NativeBinding> {
    Ok(NativeBinding::declared(
        view.declaration(),
        |cx, (value,): (Interface,)| value.debug_preview(cx),
    ))
}
