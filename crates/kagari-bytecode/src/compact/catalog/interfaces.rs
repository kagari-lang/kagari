use crate::{
    compact::{
        catalog::{
            check, direct_script,
            graph::{Graph, InheritedMethod, Work},
            ordinary_native, require, type_error,
        },
        program::{CompactFunction, CompactProgram, CompactTarget},
        verify::{VerifiedVTableAbi, VerifyError},
    },
    program::ModuleRef,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    call_contracts::{
        construction::evidence::{
            ConstructionRequirement, ConstructionSelection, ConstructionWitness,
        },
        interface::{InterfaceCallContract, InterfaceMethodSignature},
    },
    declarations::{
        FnDecl, TraitDef, TypeDefKind, callable::CallableImplementation,
        native::NativeStorageLayout,
    },
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{
        InterfaceTable, InterfaceTableApplication, PublicItem,
        bridges::InterfaceTableKey,
        named::{FunctionOrigin, NamedContract},
        proofs::ProofCatalog,
    },
    updates::CallRequirement,
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind, inheritance::interface_upcast_targets,
        substitution::TypeSubstitution, validation::types_in_scope,
    },
};
use std::collections::{HashMap, HashSet};

pub(in crate::compact) fn call<'a>(
    graph: &Graph<'a>,
    owner: usize,
    body: &'a CompactFunction,
    index: u32,
) -> Result<(&'a InterfaceCallContract, &'a TraitDef, &'a FnDecl), VerifyError> {
    let contract = body
        .interface_calls
        .get(index as usize)
        .ok_or(VerifyError::InvalidProduct("interface call contract index"))?;
    let (abi, method) = call_trait(graph, owner, contract)?;
    Ok((contract, abi, method))
}

pub(in crate::compact) fn call_signature(
    call: &InterfaceCallContract,
    abi: &TraitDef,
    cancel: &CancellationToken,
) -> Result<InterfaceMethodSignature, VerifyError> {
    let signature = call.signature(abi, cancel).map_err(type_error)?;
    require(
        signature.has_receiver && signature.value_types_valid(&[], cancel),
        "compact interface method value signature",
    )?;
    Ok(signature)
}

pub(in crate::compact) fn call_trait<'a>(
    graph: &Graph<'a>,
    owner: usize,
    call: &InterfaceCallContract,
) -> Result<(&'a TraitDef, &'a FnDecl), VerifyError> {
    require(
        call.receiver.is_none()
            && call.arguments.is_empty()
            && call.operations.is_empty()
            && call.constructions.is_empty(),
        "unsupported compact interface call contract",
    )?;
    let abi = trait_abi(graph, owner, &call.interface.declaration)?;
    let method = abi
        .methods
        .get(call.method_slot as usize)
        .ok_or(VerifyError::InvalidProduct("compact interface method slot"))?;
    Ok((abi, method))
}

pub(in crate::compact) fn trait_abi<'a>(
    graph: &Graph<'a>,
    owner: usize,
    declaration: &DefinitionId,
) -> Result<&'a TraitDef, VerifyError> {
    graph
        .callable_trait(declaration, owner)
        .ok_or(VerifyError::InvalidProduct(
            "compact interface trait visibility",
        ))
}

pub(in crate::compact) fn upcast_targets(
    graph: &Graph<'_>,
    owner: usize,
    source: &NominalTy,
    cancel: &CancellationToken,
) -> Result<Vec<NominalTy>, VerifyError> {
    interface_upcast_targets(source, &Ty::interface(source.clone()), cancel, &|id| {
        graph.ancestry_trait(id, owner).map(TraitDef::ancestry)
    })
    .map_err(type_error)
}

fn template<'a>(
    graph: &Graph<'a>,
    owner: usize,
    app: &InterfaceTableApplication,
) -> Result<(usize, &'a InterfaceTable), VerifyError> {
    let module = &graph.program.modules[owner];
    require(
        app.key.module() == &module.identity,
        "compact interface implementation must be local",
    )?;
    graph
        .interface_abi(owner, &app.key)
        .ok_or(VerifyError::InvalidProduct(
            "compact interface implementation declaration",
        ))
}

pub(super) fn hash_bridge(table: &InterfaceTable) -> bool {
    let InterfaceTableKey::Intrinsic(key) = &table.key else {
        return false;
    };
    key.interface.declaration == Protocol::Hash.definition()
        && key.interface.arguments.is_empty()
        && key.interface.associated_types.is_empty()
        && key.receiver == table.for_type
        && table.trait_type == Ty::interface(key.interface.clone())
        && table.generic_params.is_empty()
        && table.bounds.is_empty()
        && table.method_origins.is_empty()
        && table.associated_type_families.is_empty()
        && table.associated_consts.is_empty()
        && matches!(key.receiver.kind(), TyKind::Tuple(_) | TyKind::Builtin(_))
        && !key.receiver.is_never()
        && matches!(table.methods.as_slice(), [method]
            if method.implementation == CallableImplementation::Script
                && method.signature.name == "hash"
                && method.signature.generic_params.is_empty()
                && method.signature.bounds.is_empty()
                && method.signature.params.len() == 1
                && method.signature.params[0].ty == key.receiver
                && method.signature.return_type == Ty::builtin(BuiltinType::I64))
}

pub(in crate::compact) fn applied_abi(
    graph: &Graph<'_>,
    owner: usize,
    app: &InterfaceTableApplication,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<VerifiedVTableAbi, VerifyError> {
    let (declaration, template) = template(graph, owner, app)?;
    graph.references(app, owner, cancel)?;
    let valid = app.arguments.len() == template.generic_params.len()
        && types_in_scope(&app.arguments, &[], cancel);
    check(cancel)?;
    require(
        valid,
        "compact interface implementation application arguments",
    )?;
    let mut substitution = TypeSubstitution::default();
    for (parameter, argument) in template.generic_params.iter().zip(&app.arguments) {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    let apply = |ty: &Ty| {
        let ty = substitution.apply(ty, cancel).map_err(type_error)?;
        if ty.contains_projection() {
            catalog.normalize(&ty, cancel).map_err(type_error)
        } else {
            Ok(ty)
        }
    };
    Ok(VerifiedVTableAbi {
        supplier: None,
        declaration,
        receiver: apply(&template.for_type)?,
        interface: apply(&template.trait_type)?,
    })
}

pub(in crate::compact) fn construction(
    app: &InterfaceTableApplication,
    receiver: &Ty,
    interface: &Ty,
) -> Result<ConstructionWitness, VerifyError> {
    let TyKind::Trait(interface) = interface.kind() else {
        return Err(VerifyError::InvalidProduct("compact interface type"));
    };
    Ok(ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: receiver.clone(),
            interface: interface.clone(),
        },
        selection: ConstructionSelection::Declared {
            implementation: app.clone(),
            operations: vec![],
            constructions: vec![],
        },
    })
}

/// Authenticate the authored default and its placement before either can grant
/// call authority. The scoped proof catalog already re-derived any carried
/// Native placement from its source; here we connect those records to the ABI.
pub(super) fn verify_method_origin(
    graph: &Graph<'_>,
    table: &InterfaceTable,
    interface: &TraitDef,
    origin: &FunctionOrigin,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let invalid = VerifyError::InvalidProduct(
        "compact inherited method has no exact authored default or replaces an override",
    );
    require(
        graph.named(&origin.placement).is_none(),
        "compact inherited method replaces an override",
    )?;
    let Some(NamedContract::Function(source)) =
        graph.named(&origin.authored).map(|record| &record.contract)
    else {
        return Err(invalid);
    };
    let placed = graph.method_member(&origin.placement).ok_or(invalid)?;
    let native_placement = catalog.native_declaration(origin.placement.clone());
    // Named declarations carry the trait binders; the member ABI does not.
    let trait_member = project_member(source, &interface.generic_params, &interface.bounds);
    match &source.implementation {
        CallableImplementation::Script
            if interface.methods.contains(&trait_member)
                && placed.implementation == CallableImplementation::Script
                && native_placement.is_none() =>
        {
            Ok(())
        }
        CallableImplementation::Native(binding) if binding == &origin.authored => {
            let source_native = catalog
                .native_declaration(origin.authored.clone())
                .ok_or(invalid)?;
            require(
                &source_native.function == source,
                "compact inherited Native authored declaration",
            )?;
            require(
                interface.methods.contains(&trait_member),
                "compact inherited Native trait member",
            )?;
            check(cancel)?;
            require(
                native_placement.is_some_and(|native| {
                    project_member(&native.function, &table.generic_params, &table.bounds)
                        == *placed
                }),
                "compact inherited Native placement declaration",
            )
        }
        _ => Err(invalid),
    }
}

fn project_member(
    function: &FnDecl,
    parameters: &[GenericParam],
    bounds: &[GenericBound],
) -> FnDecl {
    let mut member = function.clone();
    member.signature.remove_enclosing_scope(parameters, bounds);
    member
}

pub(super) fn verify_inherited_body(
    graph: &Graph<'_>,
    body: &CompactFunction,
    inherited: &InheritedMethod<'_>,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let table = inherited.table;
    let member =
        graph
            .method_member(&body.identity.declaration)
            .ok_or(VerifyError::InvalidProduct(
                "compact inherited method placement",
            ))?;
    let signature = &member.signature;
    let arguments = &body.identity.arguments;
    let binders = || table.generic_params.iter().chain(&signature.generic_params);
    require(
        member.implementation == CallableImplementation::Script
            && arguments.len() == binders().count()
            && body.signature.params.len() == signature.params.len(),
        "compact inherited method application arity or role",
    )?;
    let mut substitution = TypeSubstitution::default();
    for (parameter, argument) in binders().zip(arguments) {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    let params = signature.params.iter().map(|param| &param.ty);
    for (expected, actual) in params
        .chain([&signature.return_type])
        .zip(body.signature.params.iter().chain([&body.signature.result]))
    {
        let expected = substitution.apply(expected, cancel).map_err(type_error)?;
        require(
            expected == *actual
                || catalog.normalize(&expected, cancel).map_err(type_error)? == *actual,
            "compact inherited method exact signature",
        )?;
    }
    for bounds in [&table.bounds, &signature.bounds] {
        for bound in substitution
            .apply_bounds(bounds, cancel)
            .map_err(type_error)?
        {
            require(
                catalog
                    .constraints_hold(&bound.ty, &bound.constraints, &[], cancel)
                    .map_err(type_error)?,
                "compact inherited method application bounds",
            )?;
        }
    }
    Ok(())
}

/// Index existing evidence without granting any proof authority. Admission
/// still checks a selected witness against the impl owner's declaration scope.
pub(super) struct BoxingProofs<'a>(
    HashMap<&'a InterfaceTableApplication, Vec<&'a ConstructionWitness>>,
);

impl<'a> BoxingProofs<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let mut witnesses = HashMap::<_, Vec<_>>::new();
        if program
            .modules
            .iter()
            .all(|module| module.vtables.is_empty())
        {
            return Ok(Self(witnesses));
        }
        let mut work = Work::new(cancel);
        let evidence = &program.update_evidence;
        let calls = evidence
            .bodies
            .iter()
            .flat_map(|body| &body.requirement.calls)
            .chain(evidence.sources.iter().flat_map(|source| &source.calls))
            .chain(&evidence.selections);
        for call in calls {
            check(cancel)?;
            if let CallRequirement::Construction(witness) = call {
                let mut pending = vec![witness.as_ref()];
                while let Some(witness) = pending.pop() {
                    work.charge(1)?;
                    if let ConstructionSelection::Declared {
                        implementation,
                        constructions,
                        ..
                    } = &witness.selection
                    {
                        work.charge(constructions.len() + implementation.arguments.len())?;
                        let valid = implementation.key.valid()
                            && implementation.arguments.len() <= MAX_NESTED_RECORDS
                            && types_in_scope(&implementation.arguments, &[], cancel);
                        check(cancel)?;
                        require(
                            valid,
                            "compact construction application identity or arguments",
                        )?;
                        witnesses.entry(implementation).or_default().push(witness);
                        pending.extend(constructions);
                    }
                }
            }
        }
        Ok(Self(witnesses))
    }

    fn prove(
        &self,
        graph: &Graph<'_>,
        owner: usize,
        bare: &ConstructionWitness,
        catalog: &ProofCatalog<'_>,
        work: &mut Work<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, VerifyError> {
        if bare.valid(catalog, &[], &[], cancel).map_err(type_error)? {
            return Ok(true);
        }
        let ConstructionSelection::Declared { implementation, .. } = &bare.selection else {
            unreachable!("table construction")
        };
        for witness in self.0.get(implementation).into_iter().flatten() {
            work.charge(1)?;
            if witness.requirement != bare.requirement {
                continue;
            }
            match graph.references(*witness, owner, cancel) {
                Ok(()) => {}
                Err(VerifyError::InvalidProduct(_)) => continue,
                Err(error) => return Err(error),
            }
            if witness
                .valid(catalog, &[], &[], cancel)
                .map_err(type_error)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(super) fn verify_tables(
    graph: &Graph<'_>,
    owner: usize,
    catalog: &ProofCatalog<'_>,
    boxing: &BoxingProofs<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<Option<VerifiedVTableAbi>>, VerifyError> {
    let module = &graph.program.modules[owner];
    if module.vtables.is_empty() {
        return Ok(Vec::new());
    }
    let mut structures = HashSet::new();
    for layout in &module.structures {
        check(cancel)?;
        structures.insert((&layout.declaration, layout.arguments.as_slice()));
    }
    let mut hosts = HashSet::new();
    for schema in &module.external_types {
        check(cancel)?;
        if matches!(schema.definition.kind, TypeDefKind::Host(_)) {
            hosts.insert(&schema.declaration);
        }
    }
    let mut seen = HashSet::new();
    let mut work = Work::new(cancel);
    let mut tables = Vec::with_capacity(module.vtables.len());
    for table in &module.vtables {
        work.charge(1)?;
        require(
            seen.insert(&table.application),
            "duplicate compact interface table",
        )?;
        if table.application.key.module() == &module.identity {
            tables.push(Some(applied_abi(
                graph,
                owner,
                &table.application,
                catalog,
                cancel,
            )?));
        } else {
            require(
                table.targets.is_empty(),
                "foreign compact interface table supplies targets",
            )?;
            tables.push(None);
        }
    }
    let mut views = HashSet::new();
    for abi in tables.iter().flatten() {
        work.charge(1)?;
        require(
            views.insert((&abi.receiver, &abi.interface)),
            "duplicate compact interface table",
        )?;
    }
    for (table, abi) in module.vtables.iter().zip(&tables) {
        let Some(abi) = abi else { continue };
        work.charge(table.targets.len())?;
        let app = &table.application;
        let valid_receiver = match abi.receiver.kind() {
            TyKind::Builtin(_) => !abi.receiver.is_never(),
            TyKind::Tuple(_) => app.key.is_bridge(),
            TyKind::Struct(ty) => {
                ty.associated_types.is_empty()
                    && ty.declaration.module() == &module.identity
                    && structures.contains(&(&ty.declaration, ty.arguments.as_slice()))
            }
            TyKind::Host(declaration) => hosts.contains(declaration),
            // Reboxing keeps the exact inner interface as a traced reference.
            // It does not expose the inner interface's hidden receiver type.
            TyKind::Trait(view) => graph.ancestry_trait(&view.declaration, owner).is_some(),
            TyKind::NativeObject(ty) => {
                ty.associated_types.is_empty()
                    && graph.nominal(&ty.declaration, owner).is_some_and(|schema| {
                        schema.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
                            && schema.generic_params.len() == ty.arguments.len()
                    })
            }
            _ => false,
        };
        require(
            valid_receiver,
            "compact interface receiver lacks an exact layout or Host/Native schema",
        )?;
        let witness = construction(app, &abi.receiver, &abi.interface)?;
        let interface = &witness.requirement.interface;
        let trait_abi = trait_abi(graph, owner, &interface.declaration)?;
        require(
            boxing.prove(graph, owner, &witness, catalog, &mut work, cancel)?,
            "compact interface construction witness",
        )?;
        let parents = upcast_targets(graph, owner, interface, cancel)?;
        work.charge(parents.len())?;
        for parent in parents.into_iter().skip(1) {
            require(
                views.contains(&(&abi.receiver, &Ty::interface(parent))),
                "compact interface parent lacks an exact local table",
            )?;
        }
        let PublicItem::InterfaceTable(template) = &module.contract.public_items[abi.declaration]
        else {
            unreachable!("verified interface template index");
        };
        require(
            template.methods.len() == trait_abi.methods.len()
                && table.targets.len() == trait_abi.methods.len()
                && table.targets.len() <= MAX_NESTED_RECORDS,
            "compact interface method table arity",
        )?;
        let mut call = InterfaceCallContract {
            interface: interface.clone(),
            method_slot: 0,
            receiver: None,
            arguments: vec![],
            constructions: vec![],
            operations: vec![],
            normalizations: vec![],
        };
        for (slot, (method, target)) in trait_abi.methods.iter().zip(&table.targets).enumerate() {
            check(cancel)?;
            if app.key.is_bridge() {
                let invalid =
                    VerifyError::InvalidProduct("compact Hash bridge target identity or role");
                let member = interface
                    .declaration
                    .child(DefinitionKind::Method, &method.signature.name, 0)
                    .map_err(|_| invalid)?;
                let expected = app.key.wrapper(&member).ok_or(invalid)?;
                let CompactTarget::Function(target) = target else {
                    return Err(invalid);
                };
                let body = graph.program.functions.get(target.index()).ok_or(invalid)?;
                require(
                    body.identity == expected
                        && !body.is_async
                        && body.signature.params == [abi.receiver.clone()]
                        && body.signature.result == Ty::builtin(BuiltinType::I64),
                    "compact Hash bridge target identity or role",
                )?;
                continue;
            }
            // The impl child and its exact application arguments determine the
            // target; an equal erased signature cannot substitute for identity.
            let declaration = app
                .key
                .authored()
                .expect("checked authored application")
                .child(DefinitionKind::Method, &method.signature.name, 0)
                .map_err(|_| VerifyError::InvalidProduct("compact interface method identity"))?;
            let invalid = VerifyError::InvalidProduct("compact interface target identity or role");
            let member = graph
                .method_member(&declaration)
                .filter(|member| {
                    member.signature.generic_params.is_empty() && member.signature.bounds.is_empty()
                })
                .ok_or(invalid)?;
            let signature = match (target, &member.implementation) {
                (CompactTarget::Function(target), CallableImplementation::Script) => {
                    let body = graph.program.functions.get(target.index()).ok_or(
                        VerifyError::InvalidProduct("compact interface target index"),
                    )?;
                    require(
                        body.identity.declaration == declaration
                            && body.identity.arguments == app.arguments
                            && body.identity.generated.is_none()
                            && !body.is_async
                            && (graph.named(&declaration).is_some_and(direct_script)
                                || graph
                                    .inherited_method(&declaration)
                                    .is_some_and(|method| method.table.key == app.key)),
                        "compact interface target identity or role",
                    )?;
                    &body.signature
                }
                (CompactTarget::Native(target), CallableImplementation::Native(binding)) => {
                    let import = ordinary_native(graph, owner, u32::from(*target))?;
                    let native = catalog
                        .native_declaration(declaration.clone())
                        .ok_or(invalid)?;
                    let declared_member = project_member(
                        &native.function,
                        &template.generic_params,
                        &template.bounds,
                    );
                    require(
                        import.instance.declaration == declaration
                            && import.instance.arguments == app.arguments
                            && import.instance.generated.is_none()
                            && &import.binding == binding
                            && native.function.signature.generic_params == template.generic_params
                            && declared_member == *member,
                        "compact interface native target identity or role",
                    )?;
                    // Module import admission independently checks the complete
                    // binding, bounds, callbacks and result adaptation.
                    &import.signature
                }
                _ => return Err(invalid),
            };
            call.method_slot = slot as u32;
            let mut expected = call.signature(trait_abi, cancel).map_err(type_error)?;
            require(
                expected.has_receiver,
                "compact interface method value signature",
            )?;
            expected.params[0] = abi.receiver.clone();
            for ty in expected.params[1..]
                .iter_mut()
                .chain([&mut expected.result])
            {
                if ty.contains_projection() {
                    *ty = catalog.normalize(ty, cancel).map_err(type_error)?;
                }
            }
            require(
                expected.value_types_valid(&[], cancel),
                "compact interface method value signature",
            )?;
            require(
                signature.params == expected.params && signature.result == expected.result,
                "compact interface target exact signature",
            )?;
        }
    }
    Ok(tables)
}

pub(super) fn resolve_vtable_aliases(
    graph: &Graph<'_>,
    mut tables: Vec<Vec<Option<VerifiedVTableAbi>>>,
    cancel: &CancellationToken,
) -> Result<Vec<Vec<VerifiedVTableAbi>>, VerifyError> {
    let mut supplied = HashMap::new();
    let mut work = Work::new(cancel);
    for (owner, module) in graph.program.modules.iter().enumerate() {
        for (index, table) in module.vtables.iter().enumerate() {
            work.charge(1)?;
            if tables[owner][index].is_some() {
                supplied.insert(&table.application, (owner, index));
            }
        }
    }
    // Resolve against independently admitted supplier tables, never another
    // alias. The importing module cannot override a target or its access scope.
    for (owner, module) in graph.program.modules.iter().enumerate() {
        for (index, table) in module.vtables.iter().enumerate() {
            work.charge(1)?;
            if tables[owner][index].is_some() {
                continue;
            }
            graph.references(&table.application, owner, cancel)?;
            let &(supplier, row) =
                supplied
                    .get(&table.application)
                    .ok_or(VerifyError::InvalidProduct(
                        "missing supplier compact interface table",
                    ))?;
            let abi = tables[supplier][row]
                .as_ref()
                .expect("admitted supplier table");
            graph.references(&abi.receiver, owner, cancel)?;
            graph.references(&abi.interface, owner, cancel)?;
            tables[owner][index] = Some(VerifiedVTableAbi {
                supplier: Some((ModuleRef::new(supplier), row)),
                declaration: abi.declaration,
                receiver: abi.receiver.clone(),
                interface: abi.interface.clone(),
            });
        }
    }
    Ok(tables
        .into_iter()
        .map(|module| {
            module
                .into_iter()
                .map(|table| table.expect("admitted or resolved table"))
                .collect()
        })
        .collect())
}
