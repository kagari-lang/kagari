use crate::compact::{
    catalog::{
        check, direct_script,
        graph::{Graph, Work},
        require, type_error,
    },
    program::CompactTarget,
    verify::VerifyError,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::{
    call_contracts::{
        construction::evidence::{
            ConstructionRequirement, ConstructionSelection, ConstructionWitness,
        },
        interface::{InterfaceCallContract, InterfaceMethodSignature},
    },
    declarations::{FnDecl, TraitDef, callable::CallableImplementation},
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, InterfaceTableApplication, proofs::ProofCatalog,
    },
    updates::CallRequirement,
};
use kagari_types::ty::{NominalTy, TyKind};
use std::collections::HashSet;

pub(in crate::compact) fn call<'a>(
    graph: &Graph<'a>,
    owner: usize,
    body: &ConcreteFunctionIdentity,
    index: u32,
) -> Result<(&'a InterfaceCallContract, &'a TraitDef, &'a FnDecl), VerifyError> {
    let Some(CallRequirement::Interface(contract)) = graph
        .body_record(body)
        .and_then(|record| record.requirement.calls.get(index as usize))
    else {
        return Err(VerifyError::InvalidProduct(
            "interface call contract index or kind",
        ));
    };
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
        signature.has_receiver
            && !signature.result.is_never()
            && signature.value_types_valid(&[], cancel),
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
            && call.constructions.is_empty()
            && call.normalizations.is_empty(),
        "unsupported compact interface call contract",
    )?;
    let abi = trait_abi(graph, owner, &call.interface)?;
    let method = abi
        .methods
        .get(call.method_slot as usize)
        .ok_or(VerifyError::InvalidProduct("compact interface method slot"))?;
    Ok((abi, method))
}

fn trait_abi<'a>(
    graph: &Graph<'a>,
    owner: usize,
    interface: &NominalTy,
) -> Result<&'a TraitDef, VerifyError> {
    require(
        interface.arguments.is_empty() && interface.associated_types.is_empty(),
        "compact interface requires a closed trait application",
    )?;
    graph
        .local_closed_interface(&interface.declaration, owner)
        .ok_or(VerifyError::InvalidProduct(
            "compact interface requires a local closed trait with required methods",
        ))
}

pub(super) fn closed_trait(abi: &TraitDef, work: &mut Work<'_>) -> Result<bool, VerifyError> {
    if !abi.generic_params.is_empty()
        || !abi.bounds.is_empty()
        || !abi.supertraits.is_empty()
        || !abi.associated_types.is_empty()
        || !abi.associated_consts.is_empty()
        || abi.conversion_adapter.is_some()
        || abi.methods.is_empty()
        || abi.methods.len() > MAX_NESTED_RECORDS
    {
        return Ok(false);
    }
    for method in &abi.methods {
        work.charge(1)?;
        if method.implementation != CallableImplementation::Required
            || !method.signature.generic_params.is_empty()
            || !method.signature.bounds.is_empty()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(in crate::compact) fn applied_abi<'a>(
    graph: &Graph<'a>,
    owner: usize,
    app: &InterfaceTableApplication,
) -> Result<&'a InterfaceTable, VerifyError> {
    let module = &graph.program.modules[owner];
    let id = app
        .key
        .authored()
        .filter(|id| id.module() == &module.identity)
        .ok_or(VerifyError::InvalidProduct(
            "compact interface implementation must be local and authored",
        ))?;
    let abi = graph.interface_abi(id).ok_or(VerifyError::InvalidProduct(
        "compact interface implementation declaration",
    ))?;
    require(
        app.arguments.is_empty()
            && abi.generic_params.is_empty()
            && abi.bounds.is_empty()
            && abi.method_origins.is_empty(),
        "unsupported compact interface implementation application",
    )?;
    Ok(abi)
}

pub(in crate::compact) fn construction(
    app: &InterfaceTableApplication,
    abi: &InterfaceTable,
) -> Result<ConstructionWitness, VerifyError> {
    let TyKind::Trait(interface) = abi.trait_type.kind() else {
        return Err(VerifyError::InvalidProduct("compact interface type"));
    };
    Ok(ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: abi.for_type.clone(),
            interface: interface.clone(),
        },
        selection: ConstructionSelection::Declared {
            implementation: app.clone(),
            operations: vec![],
            constructions: vec![],
        },
    })
}

pub(super) fn verify_tables(
    graph: &Graph<'_>,
    owner: usize,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let module = &graph.program.modules[owner];
    if module.vtables.is_empty() {
        return Ok(());
    }
    let mut structures = HashSet::new();
    for layout in &module.structures {
        check(cancel)?;
        if layout.arguments.is_empty() {
            structures.insert(&layout.declaration);
        }
    }
    let mut seen = HashSet::new();
    for table in &module.vtables {
        check(cancel)?;
        let app = &table.application;
        let abi = applied_abi(graph, owner, app)?;
        require(
            seen.insert(app.key.authored()),
            "duplicate compact interface table",
        )?;
        require(
            matches!(abi.for_type.kind(), TyKind::Struct(ty) if ty.arguments.is_empty() && ty.associated_types.is_empty()
                && ty.declaration.module() == &module.identity && structures.contains(&ty.declaration)),
            "compact interface receiver requires a local closed struct layout",
        )?;
        let witness = construction(app, abi)?;
        let interface = &witness.requirement.interface;
        let trait_abi = trait_abi(graph, owner, interface)?;
        require(
            witness
                .valid(catalog, &[], &[], cancel)
                .map_err(type_error)?,
            "compact interface construction witness",
        )?;
        require(
            abi.methods.len() == trait_abi.methods.len()
                && table.targets.len() == trait_abi.methods.len(),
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
        let implementation = app.key.authored().expect("checked authored application");
        for (slot, (method, target)) in trait_abi.methods.iter().zip(&table.targets).enumerate() {
            check(cancel)?;
            let CompactTarget::Function(target) = target else {
                return Err(VerifyError::InvalidProduct(
                    "compact interface requires script targets",
                ));
            };
            let body =
                graph
                    .program
                    .functions
                    .get(target.index())
                    .ok_or(VerifyError::InvalidProduct(
                        "compact interface target index",
                    ))?;
            // The exact impl child and the unique closed table for that impl
            // ensure that no target can belong to two applications.
            let declaration = implementation
                .child(DefinitionKind::Method, &method.signature.name, 0)
                .map_err(|_| VerifyError::InvalidProduct("compact interface method identity"))?;
            require(
                body.identity.declaration == declaration
                    && body.identity.arguments == app.arguments
                    && body.identity.generated.is_none()
                    && !body.is_async
                    && graph.method_member(&declaration).is_some_and(|member| {
                        member.implementation == CallableImplementation::Script
                            && member.signature.generic_params.is_empty()
                            && member.signature.bounds.is_empty()
                    })
                    && graph.named(&declaration).is_some_and(direct_script),
                "compact interface target identity or role",
            )?;
            call.method_slot = slot as u32;
            let mut expected = call_signature(&call, trait_abi, cancel)?;
            expected.params[0] = abi.for_type.clone();
            require(
                body.signature.params == expected.params
                    && body.signature.result == expected.result,
                "compact interface target exact signature",
            )?;
        }
    }
    Ok(())
}
