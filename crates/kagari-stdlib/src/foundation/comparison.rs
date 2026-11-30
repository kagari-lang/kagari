//! Collection comparison contracts bind the shared algorithms by semantic operation.
pub(super) mod operations;
use crate::{
    foundation::{
        comparison::operations::{self as comparison, Shape},
        interface, override_entry,
    },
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
        assembly::{
            authoring::{PendingBinding, SealedPreparation},
            draft::{ModuleDraft, TraitImplementation},
        },
        binding::{NativeBinding, NativeResult},
        catalog::DeclarationCatalog,
        declarations::FunctionDecl,
        interfaces::Interface,
        types::Type,
    },
};
use kagari_types::{
    declaration::requirement::NativeCallableRequirement,
    ty::{NominalTy, Ty},
};

const COMPARISONS: [(&str, &str, Shape, &[&str]); 3] = [
    ("list", "List", Shape::List, &["T"]),
    ("set", "Set", Shape::Set, &["T"]),
    ("map", "Map", Shape::Map, &["K", "V"]),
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
    for (family, _, shape, names) in COMPARISONS {
        bindings.push(
            Binding::function(
                format!("{family}_content_equal"),
                PendingBinding::implementation_with_send(move |view| {
                    comparison::binding(shape, view.declaration())
                }),
            )
            .with_requirements(move |signature, catalog| {
                let parameters = &signature.records().generic_params;
                if parameters.len() != names.len() {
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

pub(super) fn public_functions(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    for (family, collection, shape, names) in COMPARISONS {
        let collection = interface(module, collection, names.len())?;
        let partial_eq = interface(module, "PartialEq", 0)?;
        let key_bound = interface(module, if family == "list" { "PartialEq" } else { "Eq" }, 0)?;
        let eq = module.reference_method(&partial_eq, "eq", 0)?;
        module.define_function(
            FunctionDecl::new(format!("{family}_content_equal"))
                .returns(Type::bool())
                .documentation(format!("Compare {family} contents across compatible implementations using element protocols. Receiver object equality and lookup policies do not change this comparison. Traversal preserves completed callback effects and iterator invalidation."))
                .configure(move |function| {
                    let items = names.iter().map(|name| function.type_parameter(*name).map(|parameter| parameter.ty())).collect::<NativeResult<Vec<_>>>()?;
                    let receiver = collection.apply(items.clone())?;
                    function.parameter("left", receiver.clone())?;
                    function.parameter("right", receiver)?;
                    function.bound_draft(items[0].clone(), key_bound.apply([])?)?;
                    if let Some(value) = items.get(1) {
                        function.bound_draft(value.clone(), partial_eq.apply([])?)?;
                    }
                    for item in items {
                        function.requires_draft(eq.requirement(item, partial_eq.apply([])?, [])?)?;
                    }
                    Ok(())
                })
                .implementation_with_send(move |view| comparison::binding(shape, view.declaration())),
        )?;
    }
    Ok(())
}

pub(super) fn interface_debug(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    let debug = interface(module, "Debug", 0)?;
    for (name, parameters) in DEBUG_INTERFACES {
        let arity = parameters.len();
        let collection = interface(module, name, arity)?;
        let entry = override_entry(
            module,
            &debug,
            "debug",
            0,
            PendingBinding::implementation_with_send(debug_binding),
        )?;
        module.trait_implementation_with(arity, |items| {
            Ok(TraitImplementation {
                receiver: collection.apply(items.to_vec())?,
                interface: debug.apply([])?,
                bounds: vec![],
                bindings: vec![],
            }
            .with_overrides([entry]))
        })?;
    }
    Ok(())
}
