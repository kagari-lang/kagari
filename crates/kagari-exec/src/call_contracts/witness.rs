//! Checked operations supplied by a generic caller, independent of native binding.
use crate::{
    call_contracts::{
        bounds::expanded_bounds,
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        interface::InterfaceCallContract,
    },
    declarations::TraitDef,
    exec_types::{identity::last_segment, proofs::ProofCatalog},
    native_import::callables::{NativeCallableApplication, normalize_requirement},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{
        GenericBound, GenericParam, TyKind, inheritance,
        substitution::{TypeSubstitution, TypeTransformError},
        validation::types_in_scope,
    },
};
use std::collections::HashSet;

/// Does a bound member need a fixed target? A checked interface copy or
/// upcast already supplies its own slots. Separate impls for that interface
/// type still need concrete selections. Both inputs must come from the same
/// applied bounds. This classification does not prove either input.
pub fn needs_fixed_target(
    required: &NativeCallableRequirement,
    constructions: &[ConstructionWitness],
) -> bool {
    if !matches!(required.receiver.kind(), TyKind::Trait(_)) || !required.arguments.is_empty() {
        return true;
    }
    !constructions.iter().any(|view| {
        matches!(view.selection, ConstructionSelection::Interface)
            && view.requirement.receiver == required.receiver
            && view.requirement.interface.satisfies(&required.interface)
            && required.member.parent() == Some(&view.requirement.interface.declaration)
    })
}

/// Different bounds can require the same operation after projection, such
/// as a cursor and a collection whose `Iter` is that cursor. Each distinct
/// fixed target needs exactly one independently checked selection. The
/// caller must also validate the complete set of constructions.
pub(crate) fn operations_valid(
    operations: &[NativeCallableApplication],
    constructions: &[ConstructionWitness],
    bounds: &[GenericBound],
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    let mut expected = HashSet::new();
    for required in required_operations(bounds, &|id| catalog.trait_contract(id), cancel)? {
        let required = normalize_requirement(&required, catalog, cancel)?;
        if needs_fixed_target(&required, constructions) {
            expected.insert(required);
        }
    }
    if expected.len() != operations.len() {
        return Ok(false);
    }
    for operation in operations {
        if !operation.valid(catalog, cancel)? || !expected.remove(operation.requirement()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Enumerate the member operations guaranteed by these bounds, including
/// inherited traits. This is declaration work, never executable-body inspection.
pub fn required_operations<'a>(
    bounds: &[GenericBound],
    lookup: &impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    cancel: &CancellationToken,
) -> Result<Vec<NativeCallableRequirement>, TypeTransformError> {
    let expanded = expanded_bounds(bounds, lookup, cancel)?;
    let ancestry = |id: &DefinitionId| lookup(id).map(TraitDef::ancestry);
    let mut operations = vec![];
    for bound in &expanded {
        for interface in &bound.constraints {
            for interface in inheritance::trait_closure(interface, &bound.ty, cancel, &ancestry)? {
                let contract =
                    lookup(&interface.declaration).ok_or(TypeTransformError::InvalidContract)?;
                for method in &contract.methods {
                    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                    if !method.signature.generic_params.is_empty() {
                        continue;
                    }
                    // Static members are also promised by a bound (for example
                    // From<E>::from used by a native FromResidual implementation).
                    let operation = NativeCallableRequirement {
                        receiver: bound.ty.clone(),
                        interface: interface.clone(),
                        member: (interface.declaration)
                            .child(DefinitionKind::Method, &method.signature.name, 0)
                            .ok()
                            .ok_or(TypeTransformError::InvalidContract)?,
                        arguments: vec![],
                    };
                    if !operations.contains(&operation) {
                        operations.push(operation);
                    }
                    if operations.len() > 4096 {
                        return Err(TypeTransformError::LimitExceeded);
                    }
                }
            }
        }
    }
    Ok(operations)
}

/// Instantiate a member declaration with a raw constrained receiver, rather
/// than the boxed interface receiver used by ordinary interface dispatch.
pub fn requirement_signature(
    requirement: &NativeCallableRequirement,
    contract: &TraitDef,
    cancel: &CancellationToken,
) -> Result<Signature, TypeTransformError> {
    let slot = contract
        .methods
        .iter()
        .position(|method| {
            (requirement.member).parent() == Some(&requirement.interface.declaration)
                && last_segment(&requirement.member).is_some_and(|segment| {
                    segment.name == method.signature.name
                        && segment.kind == DefinitionKind::Method
                        && segment.occurrence == 0
                })
        })
        .ok_or(TypeTransformError::InvalidContract)?;
    let call = InterfaceCallContract {
        constructions: vec![],
        normalizations: vec![],
        receiver: Some(requirement.receiver.clone()),
        operations: vec![],
        interface: requirement.interface.clone(),
        method_slot: slot as u32,
        arguments: requirement.arguments.clone(),
    };
    let signature = call.signature(contract, cancel)?;
    Ok(Signature {
        params: signature.params,
        result: signature.result,
    })
}

pub fn requirement_signature_in_scope(
    requirement: &NativeCallableRequirement,
    catalog: &ProofCatalog<'_>,
    parameters: &[GenericParam],
    assumptions: &[GenericBound],
    cancel: &CancellationToken,
) -> Result<Option<Signature>, TypeTransformError> {
    let Some(contract) = catalog.trait_contract(&requirement.interface.declaration) else {
        return Ok(None);
    };
    let signature = requirement_signature(requirement, contract, cancel)?;
    if !types_in_scope(
        signature
            .params
            .iter()
            .chain([&signature.result])
            .chain(&requirement.arguments),
        parameters,
        cancel,
    ) || !catalog.holds(
        &requirement.interface,
        &requirement.receiver,
        assumptions,
        cancel,
    )? {
        return Ok(None);
    }
    let method = contract
        .methods
        .iter()
        .find(|method| {
            last_segment(&requirement.member)
                .is_some_and(|member| member.name == method.signature.name)
        })
        .ok_or(TypeTransformError::InvalidContract)?;
    let mut substitution = TypeSubstitution::default();
    substitution.bind_receiver(&requirement.interface.declaration, &requirement.receiver);
    for (parameter, argument) in contract
        .generic_params
        .iter()
        .zip(&requirement.interface.arguments)
        .chain(
            method
                .signature
                .generic_params
                .iter()
                .zip(&requirement.arguments),
        )
    {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    for bound in substitution.apply_bounds(&method.signature.bounds, cancel)? {
        if !catalog.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
            return Ok(None);
        }
    }
    Ok(Some(signature))
}
