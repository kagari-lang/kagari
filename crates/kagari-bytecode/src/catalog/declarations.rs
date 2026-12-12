use crate::{
    catalog::{
        check, direct_script,
        graph::Graph,
        interfaces, layout_error, local_script_arity, native_callable_access, protocol_helper,
        require,
        storage::{self, Storage},
        type_error,
    },
    program::{CompactFunction, CompactProgram, SlotType},
    verify::{VerifiedVTableAbi, VerifyError, host_handle_call},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        TraitDef,
        applications::ApplicationValidator,
        callable::CallableImplementation,
        host::{HostFunctionEffects, HostPassingStyle},
        schema::future_shape_valid,
        verify::{DeclarationValidationError, validate_native_declarations},
    },
    exec_types::{
        ClosureKind, GeneratedEntry, InterfaceTable, PublicItem, applications,
        bridges::ProtocolHelper,
        inherent,
        named::{NamedContract, correspondence, origins, verify as named_verify},
        proofs::{
            ProofCatalog,
            implementation::Implementation,
            resources::{ProgramProofs, ProofModule},
        },
        verify::{self, private_types},
    },
    host::{self, external},
    layout,
    native_import::{NativeImport, foundation::FoundationNative},
    slots::{self, FunctionTypeFacts},
};
use kagari_types::{
    language::{
        Protocol,
        binding::{bound_declaration, future_declaration, result_declaration},
        operation::NativeCallableRequirement,
        schema::CoreEnum,
    },
    scalar::BuiltinType,
    ty::{GenericBound, NominalTy, Ty, TyKind, substitution::TypeSubstitution},
    visibility::Visibility,
};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn proofs<'a>(
    program: &'a CompactProgram,
    cancel: &CancellationToken,
) -> Result<ProgramProofs<'a>, VerifyError> {
    let mut modules = Vec::new();
    for module in &program.modules {
        check(cancel)?;
        let contract = &module.contract;
        let mut contracts = Vec::new();
        let mut implementations = Vec::new();
        let root = DefinitionId::root(module.identity.clone())
            .map_err(|_| VerifyError::InvalidProduct("module identity"))?;
        for item in &contract.public_items {
            check(cancel)?;
            match item {
                PublicItem::Trait(abi) => {
                    let id = root
                        .child(DefinitionKind::Trait, &abi.name, 0)
                        .map_err(|_| VerifyError::InvalidProduct("trait identity"))?;
                    contracts.push((id, abi));
                }
                PublicItem::InterfaceTable(table) => {
                    require(
                        !table.key.is_bridge() || interfaces::hash_bridge(table),
                        "intrinsic interface implementation unsupported in Slice 1",
                    )?;
                    implementations.push(Implementation::Interface(table));
                }
                _ => {}
            }
        }
        contracts.extend(
            contract
                .trait_contracts
                .iter()
                .map(|record| (record.declaration.clone(), &record.abi)),
        );
        modules.push(ProofModule {
            implementations,
            enumerations: module.enumerations.iter().collect(),
            contracts,
            native_declarations: contract.native_declarations.iter().collect(),
        });
    }
    verify_native_result_vtables(program, cancel)?;
    ProgramProofs::new(modules, cancel).map_err(type_error)
}

fn verify_associated_outputs(
    table: &InterfaceTable,
    interface: &NominalTy,
    declaration: &TraitDef,
    assumptions: &[GenericBound],
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut substitution =
        TypeSubstitution::for_owner(&interface.declaration, &interface.arguments);
    substitution.bind_receiver(&interface.declaration, &table.for_type);
    for member in &declaration.associated_types {
        check(cancel)?;
        require(
            member.generic_params.is_empty() && member.parameter_bounds.is_empty(),
            "generic associated implementation types are unsupported",
        )?;
        if member.bounds.is_empty() {
            continue;
        }
        let actual = interface.associated_types.get(&member.declaration).ok_or(
            VerifyError::InvalidProduct("missing associated implementation type"),
        )?;
        let constraints = substitution
            .apply_associated_bounds(&member.bounds, interface, &table.for_type, cancel)
            .map_err(type_error)?;
        require(
            catalog
                .constraints_hold(actual, &constraints, assumptions, cancel)
                .map_err(type_error)?,
            "associated implementation output bounds",
        )?;
    }
    Ok(())
}

pub(super) fn verify_module(
    graph: &Graph<'_>,
    index: usize,
    bodies: &[(usize, &CompactFunction)],
    catalog: &ProofCatalog<'_>,
    storage: &Storage<'_>,
    boxing: &interfaces::BoxingProofs<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<Option<VerifiedVTableAbi>>, VerifyError> {
    let module = &graph.program.modules[index];
    let contract = &module.contract;
    let owner = &module.identity;

    verify::validate(&contract.public_items, owner, cancel).map_err(layout_error)?;
    private_types::validate(
        &contract.private_types,
        &contract.public_items,
        owner,
        &module.structures,
        &module.enumerations,
        cancel,
    )
    .map_err(layout_error)?;
    named_verify::validate(
        &contract.named_declarations,
        &contract.public_items,
        owner,
        cancel,
    )
    .map_err(layout_error)?;
    validate_native_declarations(&contract.native_declarations, owner, cancel).map_err(
        |error| match error {
            DeclarationValidationError::Cancelled => VerifyError::Cancelled,
            _ => VerifyError::InvalidProduct("native declarations"),
        },
    )?;
    require(
        inherent::native_signatures_match(&contract.public_items, &contract.native_declarations),
        "native inherent declaration",
    )?;
    verify::validate_trait_contracts(
        &contract.trait_contracts,
        &contract.public_items,
        owner,
        cancel,
    )
    .map_err(layout_error)?;
    let result = result_declaration();
    if module
        .enumerations
        .iter()
        .any(|layout| layout.declaration == result)
    {
        require(
            matches!(graph.public_type(&result, index), Some(PublicItem::Type(ty)) if CoreEnum::Result.shape_valid(&result, ty.shape())),
            "canonical Result layout declaration",
        )?;
    }
    let visible_traits = graph.bind_trait_references(index, cancel)?;
    for item in &contract.public_items {
        check(cancel)?;
        if let PublicItem::InterfaceTable(table) = item {
            let TyKind::Trait(interface) = table.trait_type.kind() else {
                return Err(VerifyError::InvalidProduct("interface declaration"));
            };
            let declaration = visible_traits
                .get(&interface.declaration)
                .ok_or(VerifyError::InvalidProduct("interface owner declaration"))?;
            require(
                verify::interface_contract_matches(table, declaration, cancel)
                    && verify::interface_methods_match(
                        table,
                        declaration,
                        &|ty| catalog.normalize(ty, cancel),
                        cancel,
                    ),
                "interface implementation ABI",
            )?;
            for origin in &table.method_origins {
                check(cancel)?;
                interfaces::verify_method_origin(
                    graph,
                    table,
                    declaration,
                    origin,
                    catalog,
                    cancel,
                )?;
            }
            let assumptions = catalog
                .expand_bounds(&table.bounds, cancel)
                .map_err(type_error)?;
            verify_associated_outputs(
                table,
                interface,
                declaration,
                &assumptions,
                catalog,
                cancel,
            )?;
            for parent in catalog
                .ancestry(interface, &table.for_type, cancel)
                .map_err(type_error)?
                .into_iter()
                .skip(1)
            {
                require(
                    catalog
                        .holds(&parent, &table.for_type, &assumptions, cancel)
                        .map_err(type_error)?,
                    "missing parent implementation proof",
                )?;
            }
            if matches!(table.for_type.kind(), TyKind::Host(_)) {
                require(
                    catalog
                        .implementation_count(interface, &table.for_type, &table.bounds, cancel)
                        .map_err(type_error)?
                        == 1,
                    "ambiguous Host interface implementation",
                )?;
            }
        }
    }
    host::validate(
        &module.external_types,
        &contract.public_items,
        &module.structures,
        &module.enumerations,
        cancel,
    )
    .map_err(layout_error)?;
    require(
        external::bindings_match(
            &module.external_types,
            |id| match graph.public_type(&id, index) {
                Some(PublicItem::Type(definition)) => Some(definition),
                _ => None,
            },
            cancel,
        )
        .map_err(layout_error)?,
        "external type differs from its owner",
    )?;
    graph.references(contract, index, cancel)?;
    for named in &contract.named_declarations {
        check(cancel)?;
        let parent = named
            .declaration
            .parent()
            .ok_or(VerifyError::InvalidProduct("named declaration parent"))?;
        graph.declaration(parent, index)?;
    }
    graph.references(&module.external_types, index, cancel)?;
    graph.references(&module.structures, index, cancel)?;
    graph.references(&module.enumerations, index, cancel)?;
    graph.references(&module.statics, index, cancel)?;
    let vtables = interfaces::verify_tables(graph, index, catalog, boxing, cancel)?;
    graph.references(&module.host_fields, index, cancel)?;
    graph.references(&module.native_imports, index, cancel)?;
    layout::validate_layouts(&module.structures, cancel).map_err(layout_error)?;
    layout::validate_enum_layouts(&module.enumerations, &module.structures, cancel)
        .map_err(layout_error)?;
    require(
        layout::struct_abi_matches(&module.structures, owner, &contract.public_items, cancel)
            .map_err(|_| VerifyError::Cancelled)?,
        "structure layout ABI",
    )?;
    require(
        layout::enum_abi_matches(&module.enumerations, owner, &contract.public_items, cancel)
            .map_err(|_| VerifyError::Cancelled)?,
        "enum layout ABI",
    )?;
    storage::verify_applied_layouts(graph, index, catalog, cancel)?;
    storage::verify_fields(module, cancel)?;
    for value in &module.constants {
        check(cancel)?;
        require(value.is_canonical(), "typed constant payload")?;
    }

    let validator = ApplicationValidator::new(
        cancel,
        |id| visible_traits.get(id),
        |id| {
            graph
                .nominal(id, index)
                .map(|definition| (definition.kind, definition.generic_params.len()))
        },
    );
    applications::validate_declarations(
        &validator,
        owner,
        &contract.public_items,
        &contract.trait_contracts,
        &contract.private_types,
        &contract.named_declarations,
        cancel,
    )
    .map_err(type_error)?;
    for table in &module.vtables {
        check(cancel)?;
        validator
            .types(&table.application.arguments)
            .map_err(type_error)?;
    }
    applications::validate_layouts(&validator, &module.structures, &module.enumerations, cancel)
        .map_err(type_error)?;
    validate_natives(graph, index, catalog, cancel)?;
    for declaration in &contract.native_declarations {
        applications::validate_native_declaration(&validator, declaration, cancel)
            .map_err(type_error)?;
    }
    for slot in &module.statics {
        applications::validate_types(&validator, [&slot.contract.ty], cancel)
            .map_err(type_error)?;
    }
    for import in &module.native_imports {
        validator
            .types(&import.instance.arguments)
            .map_err(type_error)?;
        validator.bounds(&import.requirements).map_err(type_error)?;
        for call in &import.callables {
            check(cancel)?;
            let requirement = call.requirement();
            validator
                .validate_type(&requirement.receiver)
                .map_err(type_error)?;
            validator
                .trait_application(&requirement.interface)
                .map_err(type_error)?;
            validator
                .types(&requirement.arguments)
                .map_err(type_error)?;
        }
        applications::validate_types(
            &validator,
            import
                .signature
                .params
                .iter()
                .chain([&import.signature.result]),
            cancel,
        )
        .map_err(type_error)?;
    }
    let native_types = contract
        .native_declarations
        .iter()
        .flat_map(|declaration| {
            let signature = &declaration.function.signature;
            signature
                .params
                .iter()
                .map(|param| &param.ty)
                .chain([&signature.return_type])
                .chain(&declaration.concrete_result)
        })
        .chain(module.native_imports.iter().flat_map(|import| {
            import
                .signature
                .params
                .iter()
                .chain([&import.signature.result])
        }));
    let body_types = bodies.iter().flat_map(|(_, function)| {
        function
            .signature
            .params
            .iter()
            .chain([&function.signature.result])
            .chain(
                function
                    .refs
                    .iter()
                    .chain(&function.scalars)
                    .map(SlotType::semantic_type),
            )
    });
    require(
        host::references_present(
            &module.external_types,
            native_types
                .chain(body_types)
                .chain(module.statics.iter().map(|slot| &slot.contract.ty)),
            cancel,
        )
        .map_err(|_| VerifyError::Cancelled)?,
        "missing external Host schema",
    )?;
    let mut by_identity = HashMap::new();
    let mut pending_closure_factories = HashSet::new();
    let mut facts = Vec::new();
    for &(slot, function) in bodies {
        check(cancel)?;
        let identity = &function.identity;
        require(
            identity.within_wire_limits() && identity.valid_placement(owner),
            "compact body placement",
        )?;
        require(
            match identity.generated.as_deref() {
                None
                | Some(
                    GeneratedEntry::ProtocolHelper(_)
                    | GeneratedEntry::BridgeWrapper(_)
                    | GeneratedEntry::RelocatedLocal { .. },
                ) => !function.is_async,
                Some(
                    entry @ (GeneratedEntry::AsyncResume { .. } | GeneratedEntry::Closure { .. }),
                ) => function.is_async == entry.is_future_body(),
                _ => false,
            },
            "unsupported compact body suspension role",
        )?;
        require(
            by_identity.insert(identity, function).is_none(),
            "duplicate compact body",
        )?;
        if protocol_helper(identity, owner) {
            let Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                protocol,
                receiver,
                ..
            })) = identity.generated.as_deref()
            else {
                unreachable!("known helper role")
            };
            let declaration = protocol.definition();
            let member = declaration
                .child(
                    DefinitionKind::Method,
                    if *protocol == Protocol::Hash {
                        "hash"
                    } else {
                        "eq"
                    },
                    0,
                )
                .map_err(|_| VerifyError::InvalidProduct("compact protocol helper member"))?;
            let requirement = NativeCallableRequirement {
                receiver: receiver.clone(),
                interface: NominalTy {
                    declaration,
                    arguments: vec![],
                    associated_types: Default::default(),
                },
                member,
                arguments: vec![],
            };
            require(
                catalog
                    .implicit_callable_signature(&requirement, &[], cancel)
                    .map_err(type_error)?
                    .as_ref()
                    == Some(&function.signature),
                "compact protocol helper exact signature or proof",
            )?;
        }
        if matches!(
            identity.generated.as_deref(),
            Some(GeneratedEntry::Closure {
                kind: ClosureKind::AsyncFactory,
                ..
            })
        ) {
            pending_closure_factories.insert(identity);
        }
        graph.references(identity, index, cancel)?;
        graph.references(&function.signature.params, index, cancel)?;
        graph.references(&function.signature.result, index, cancel)?;
        validator.types(&identity.arguments).map_err(type_error)?;
        let facts_for_function = Facts::new(function);
        require(
            slots::types_valid(&facts_for_function, Some(identity), cancel),
            "concrete compact slot types",
        )?;
        for local in function.refs.iter().chain(&function.scalars) {
            check(cancel)?;

            graph.references(local.semantic_type(), index, cancel)?;
        }
        applications::validate_slots(&validator, &facts_for_function, cancel)
            .map_err(type_error)?;
        for call in &function.interface_calls {
            graph.references(call, index, cancel)?;
            let (abi, _) = interfaces::call_trait(graph, index, call)?;
            require(
                call.checked_dynamic_signature(abi, catalog, cancel)
                    .map_err(type_error)?
                    .is_some(),
                "compact interface call application bounds",
            )?;
        }
        if identity.declaration.kind() == Some(DefinitionKind::Static) {
            require(
                storage.has_initializer(&identity.declaration, slot),
                "unbound static initializer",
            )?;
        } else if identity.generated.is_none() {
            verify_callable(graph, function, catalog, cancel)?;
        }
        facts.push((identity, facts_for_function));
    }
    origins::validate(
        catalog,
        &contract.function_origins,
        owner,
        cancel,
        facts.iter().map(|(id, facts)| (*id, facts)),
        |id| graph.named(&id),
    )
    .map_err(type_error)?;
    let mut future_checked = false;
    for &(_, function) in bodies {
        check(cancel)?;
        match function.identity.generated.as_deref() {
            Some(GeneratedEntry::AsyncResume { factory }) => {
                let factory = by_identity
                    .get(factory.as_ref())
                    .ok_or(VerifyError::InvalidProduct("missing compact async factory"))?;
                verify_resume(graph, index, factory, function)?;
                pending_closure_factories.remove(&factory.identity);
            }
            Some(GeneratedEntry::Closure { owner, kind, .. }) => {
                require(
                    by_identity.contains_key(owner.as_ref()),
                    "missing compact closure creator",
                )?;
                if *kind == ClosureKind::AsyncBlock {
                    require(
                        function.signature.params.is_empty(),
                        "compact async block has user parameters",
                    )?;
                    if !future_checked {
                        let declaration = future_declaration();
                        require(
                            matches!(graph.public_type(&declaration, index), Some(PublicItem::Type(definition))
                                if future_shape_valid(&declaration, definition)),
                            "compact async block Future ABI",
                        )?;
                        future_checked = true;
                    }
                }
            }
            _ => {}
        }
    }
    require(
        pending_closure_factories.is_empty(),
        "missing compact async closure resume",
    )?;
    check(cancel)?;
    Ok(vtables)
}

fn verify_resume(
    graph: &Graph<'_>,
    owner: usize,
    factory: &CompactFunction,
    resume: &CompactFunction,
) -> Result<(), VerifyError> {
    // Named bodies in this catalog already proved their script ABI. Generated
    // factories instead expose a checked function type at MakeClosure.
    require(
        !factory.is_async
            && (factory.identity.named_declaration().is_some()
                || matches!(
                    factory.identity.generated.as_deref(),
                    Some(GeneratedEntry::Closure {
                        kind: ClosureKind::AsyncFactory,
                        ..
                    })
                )),
        "compact async factory role",
    )?;
    let TyKind::NativeObject(future) = factory.signature.result.kind() else {
        return Err(VerifyError::InvalidProduct(
            "compact async factory Future ABI",
        ));
    };
    require(
        future.associated_types.is_empty()
            && matches!(future.arguments.as_slice(), [output] if output == &resume.signature.result)
            && matches!(graph.public_type(&future.declaration, owner), Some(PublicItem::Type(definition))
                if future_shape_valid(&future.declaration, definition)),
        "compact async factory Future ABI",
    )?;
    require(
        factory.signature.params == resume.signature.params,
        "compact async resume parameters",
    )
}

fn verify_callable(
    graph: &Graph<'_>,
    function: &CompactFunction,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let id = &function.identity.declaration;
    if let Some(inherited) = graph.inherited_method(id) {
        return interfaces::verify_inherited_body(graph, function, inherited, catalog, cancel);
    }
    let record = graph.named(id).ok_or(VerifyError::InvalidProduct(
        "body has no named callable declaration",
    ))?;
    let NamedContract::Function(declaration) = &record.contract else {
        return Err(VerifyError::InvalidProduct(
            "body has no callable declaration",
        ));
    };
    let local = local_script_arity(record);
    if local == Some(0) {
        require(
            function.identity.arguments.is_empty()
                && function.signature.params.iter().eq(declaration
                    .signature
                    .params
                    .iter()
                    .map(|param| &param.ty))
                && function.signature.result == declaration.signature.return_type,
            "local function body signature differs from declaration",
        )?;
        return Ok(());
    }
    require(
        local.is_some() || direct_script(record),
        "body has no checked direct script declaration",
    )?;
    require(
        declaration.signature.generic_params.len() == function.identity.arguments.len(),
        "callable application arity",
    )?;
    let mut substitution = TypeSubstitution::default();
    for (parameter, argument) in declaration
        .signature
        .generic_params
        .iter()
        .zip(&function.identity.arguments)
    {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    let impl_bounds = if id.kind() == Some(DefinitionKind::Method) {
        let parent = id.parent().and_then(|id| graph.named(id));
        let Some(NamedContract::Implementation(implementation)) =
            parent.map(|record| &record.contract)
        else {
            return Err(VerifyError::InvalidProduct(
                "missing script method implementation",
            ));
        };
        require(
            declaration
                .signature
                .generic_params
                .starts_with(&implementation.generic_params),
            "script method implementation binders",
        )?;
        if implementation.trait_type.is_some() || record.visibility == Visibility::Public {
            // The named inventory already checked the table's enclosing header.
            let mut member = declaration.clone();
            member
                .signature
                .remove_enclosing_scope(&implementation.generic_params, &implementation.bounds);
            require(
                graph.method_member(id) == Some(&member),
                "script method differs from checked implementation table",
            )?;
        }
        implementation.bounds.as_slice()
    } else {
        &[]
    };
    for bound in substitution
        .apply_bounds(impl_bounds, cancel)
        .map_err(type_error)?
        .into_iter()
        .chain(
            substitution
                .apply_bounds(&declaration.signature.bounds, cancel)
                .map_err(type_error)?,
        )
    {
        require(
            catalog
                .constraints_hold(&bound.ty, &bound.constraints, &[], cancel)
                .map_err(type_error)?,
            "callable application bounds",
        )?;
    }
    Ok(())
}

fn validate_natives(
    graph: &Graph<'_>,
    index: usize,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let module = &graph.program.modules[index];
    for record in &module.contract.named_declarations {
        check(cancel)?;
        if let NamedContract::Function(function) = &record.contract
            && matches!(function.implementation, CallableImplementation::Native(_))
        {
            require(
                catalog
                    .native_declaration(record.declaration.clone())
                    .is_some_and(|native| &native.function == function),
                "native named declaration mismatch",
            )?;
        }
    }
    for native in &module.contract.native_declarations {
        check(cancel)?;
        let reserved = FoundationNative::for_id(&native.declaration);
        require(
            match reserved {
                Some(entry) => {
                    entry.declaration_matches(native)
                        && match entry {
                            FoundationNative::RangeBound(_) => {
                                let bound = bound_declaration();
                                matches!(graph.public_type(&bound, index), Some(PublicItem::Type(ty))
                                    if CoreEnum::Bound.shape_valid(&bound, ty.shape()))
                            }
                            _ => entry
                                .schema_matches(&module.identity, &module.contract.public_items),
                        }
                }
                None => {
                    !matches!(&native.function.implementation, CallableImplementation::Native(binding)
                    if FoundationNative::for_id(binding).is_some())
                }
            },
            "reserved Foundation native declaration or schema",
        )?;
        if let CallableImplementation::Native(binding) = &native.function.implementation
            && binding != &native.declaration
            && binding.parent().and_then(DefinitionId::kind) == Some(DefinitionKind::Trait)
        {
            require(
                graph
                    .inherited_method(&native.declaration)
                    .is_some_and(|origin| origin.authored == binding),
                "native trait default binding has no authenticated placement",
            )?;
        }
        if let Some(record) = graph.named(&native.declaration) {
            require(
                matches!(&record.contract, NamedContract::Function(function) if function == &native.function),
                "native named declaration mismatch",
            )?;
        }
    }
    require(
        !module.contract.public_items.iter().any(|item| {
            matches!(item, PublicItem::Function(function)
        if matches!(&function.implementation, CallableImplementation::Native(binding)
            if FoundationNative::for_id(binding).is_some()))
        }),
        "reserved Foundation native is not public",
    )?;
    let mut imports = HashSet::new();
    for import in &module.native_imports {
        check(cancel)?;
        require(
            import.instance.within_wire_limits() && imports.insert(&import.instance),
            "duplicate or oversized native application",
        )?;
        require(
            FoundationNative::import_allowed(import, &module.identity),
            "reserved Foundation import ownership",
        )?;
        let native = catalog
            .native_declaration(import.instance.declaration.clone())
            .ok_or(VerifyError::InvalidProduct(
                "native import has no visible declaration",
            ))?;
        let id = &import.instance.declaration;
        if FoundationNative::for_id(id).is_none() {
            require(
                native.function.host_policy.as_ref().is_none_or(|policy| {
                    policy.passing == [HostPassingStyle::SharedBorrow]
                        && matches!(
                            policy.effects,
                            HostFunctionEffects {
                                may_allocate: false,
                                may_read_immutable_configuration: false,
                                may_suspend: false,
                                may_trap: _,
                                may_call_host_services: _,
                                may_mutate_host_state: _,
                            }
                        )
                        && host_text_import(import)
                }) || (host_handle_call(native)
                    && import.receiver_access.is_none()
                    && import.result_adapter.is_none()
                    && import.callables.is_empty()),
                "unsupported compact Host call policy or carrier",
            )?;
            require(
                (graph.named(id).is_none() && graph.inherited_method(id).is_none())
                    || native_callable_access(graph, index, id),
                "ordinary native import visibility or declaration owner",
            )?;
        }
        require(
            import
                .matches_declaration(native, catalog, cancel)
                .map_err(type_error)?,
            "native import differs from declaration",
        )?;
        if let Some(adapter) = &import.result_adapter {
            let owner = graph.owner(adapter.implementation.key.module())?;
            let abi =
                interfaces::applied_abi(graph, owner, &adapter.implementation, catalog, cancel)?;
            require(
                abi.receiver == adapter.receiver && abi.interface == import.signature.result,
                "native result adapter construction types",
            )?;
        }
    }
    Ok(())
}

// This loan is for an immutable script String, never for a Host capability.
fn host_text_import(import: &NativeImport) -> bool {
    matches!(import.signature.params.as_slice(), [text]
        if matches!(text.kind(), TyKind::Builtin(BuiltinType::String)))
        && matches!(
            import.signature.result.kind(),
            TyKind::Builtin(BuiltinType::Unit)
        )
        && import.receiver_access.is_none()
        && import.result_adapter.is_none()
        && import.callables.is_empty()
}

fn verify_native_result_vtables(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut required = HashSet::new();
    for module in &program.modules {
        check(cancel)?;
        for import in &module.native_imports {
            check(cancel)?;
            if let Some(adapter) = &import.result_adapter {
                required.insert(&adapter.implementation);
            }
        }
    }
    if required.is_empty() {
        return Ok(());
    }
    // Checked declarations alone cannot construct a box. Resolve each exact
    // application in its owner's executable inventory, then let that module's
    // ordinary vtable verification prove the construction and all its targets.
    for module in &program.modules {
        check(cancel)?;
        for table in &module.vtables {
            check(cancel)?;
            if table.application.key.module() == &module.identity {
                required.remove(&table.application);
            }
        }
    }
    require(required.is_empty(), "missing native result adapter vtable")
}

pub(super) fn unique_named(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    correspondence::validate_inventory(
        program
            .modules
            .iter()
            .flat_map(|module| &module.contract.named_declarations),
        cancel,
    )
    .map_err(super::reference_error)
}

pub(super) struct Facts<'a> {
    function: &'a CompactFunction,
    params: BTreeMap<usize, Ty>,
}

impl<'a> Facts<'a> {
    pub(super) fn new(function: &'a CompactFunction) -> Self {
        Self {
            function,
            params: function
                .signature
                .params
                .iter()
                .cloned()
                .enumerate()
                .collect(),
        }
    }
}

impl FunctionTypeFacts for Facts<'_> {
    fn protocol_adapter(&self) -> Option<&NativeCallableRequirement> {
        None
    }

    fn params(&self) -> &BTreeMap<usize, Ty> {
        &self.params
    }

    fn result(&self) -> Option<&Ty> {
        Some(&self.function.signature.result)
    }

    fn value_types(&self) -> impl Iterator<Item = &Ty> {
        self.function
            .refs
            .iter()
            .chain(&self.function.scalars)
            .map(SlotType::semantic_type)
    }
}
