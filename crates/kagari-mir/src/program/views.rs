//! Linked checks use the producer's concrete parent edges and member slots.
//! Projected outputs have already been selected in the declaration's source scope.
use super::{ProgramErrorKind, records::InterfaceView};
use crate::function::MirModule;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    call_contracts::interface::slot_template,
    decode_limits::{MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
    exec_types::trait_contract,
};
use kagari_types::ty::{
    NominalTy, Ty,
    matching::matches_except_projections,
    substitution::{TypeSubstitution, resolve_associated_outputs},
    validation::types_in_scope,
};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn validate(
    views: &BTreeMap<NominalTy, InterfaceView>,
    modules: &[&MirModule],
    indices: &HashMap<ModuleIdentity, usize>,
    cancel: &CancellationToken,
) -> Result<(), ProgramErrorKind> {
    if views.len() > MAX_TABLE_RECORDS {
        return Err(ProgramErrorKind::InvalidGraph);
    }
    let mut incoming = HashMap::new();
    for (application, view) in views {
        cancel.check().map_err(|_| ProgramErrorKind::Cancelled)?;
        let id = &application.declaration;
        let invalid = || {
            if cancel.check().is_err() {
                ProgramErrorKind::Cancelled
            } else {
                ProgramErrorKind::InterfaceContract(id.clone())
            }
        };
        let owner = indices
            .get(id.module())
            .map(|index| modules[*index])
            .ok_or_else(invalid)?;
        let contract = trait_contract(
            &owner.identity,
            &owner.abi.public_items,
            &owner.abi.trait_contracts,
            id,
        )
        .ok_or_else(invalid)?;
        let ty = Ty::interface(application.clone());
        if !types_in_scope([&ty], &[], cancel)
            || application.arguments.len() != contract.generic_params.len()
            || application.associated_types.len() != contract.associated_types.len()
            || !contract.associated_consts.is_empty()
            || contract.associated_types.iter().any(|member| {
                !member.generic_params.is_empty()
                    || !application
                        .associated_types
                        .contains_key(&member.declaration)
            })
            || view.parents.len() > MAX_NESTED_RECORDS
            || view.parents.len() != contract.supertraits.len()
            || view.slots.len() > MAX_NESTED_RECORDS
            || view.slots.len() != contract.methods.len()
        {
            return Err(invalid());
        }
        // Keep one check per declared edge. Distinct declarations can
        // coincide after substitution, e.g. Parent<T> and Parent<i32>.
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in contract.generic_params.iter().zip(&application.arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let receiver = Ty::self_type(id.clone());
        for (parent, declared) in view.parents.iter().zip(&contract.supertraits) {
            cancel.check().map_err(|_| ProgramErrorKind::Cancelled)?;
            let template = substitution
                .apply_nominal(declared, cancel)
                .map_err(|_| invalid())?;
            let expected = resolve_associated_outputs(
                &Ty::interface(template),
                application,
                &receiver,
                cancel,
            )
            .map_err(|_| invalid())?;
            if !views.contains_key(parent)
                || !matches_except_projections(&expected, &Ty::interface(parent.clone()), cancel)
                    .unwrap_or(false)
            {
                return Err(invalid());
            }
            *incoming.entry(parent).or_insert(0_usize) += 1;
        }
        for (slot, signature) in view.slots.iter().enumerate() {
            let expected =
                slot_template(application, contract, slot, cancel).map_err(|_| invalid())?;
            let actual = signature.params.iter().chain([&signature.result]);
            if expected.params.len() != signature.params.len()
                || !types_in_scope(actual.clone(), &[], cancel)
                || !expected
                    .params
                    .iter()
                    .chain([&expected.result])
                    .zip(actual)
                    .all(|(ty, actual)| {
                        matches_except_projections(ty, actual, cancel).unwrap_or(false)
                    })
            {
                return Err(invalid());
            }
        }
    }
    // Remove sources once. Diamonds share the same parent row, and a cycle
    // leaves at least one incoming edge after all reachable sources drain.
    let mut pending: Vec<_> = views
        .keys()
        .filter(|id| !incoming.contains_key(*id))
        .collect();
    while let Some(application) = pending.pop() {
        cancel.check().map_err(|_| ProgramErrorKind::Cancelled)?;
        for parent in &views[application].parents {
            let count = incoming
                .get_mut(parent)
                .ok_or(ProgramErrorKind::InvalidGraph)?;
            *count -= 1;
            if *count == 0 {
                incoming.remove(parent);
                pending.push(parent);
            }
        }
    }
    if !incoming.is_empty() {
        return Err(ProgramErrorKind::InvalidGraph);
    }
    Ok(())
}

/// Compare whole applications, including associated outputs, along explicit edges.
pub(super) fn reaches(
    views: &BTreeMap<NominalTy, InterfaceView>,
    source: &NominalTy,
    target: &NominalTy,
    cancel: &CancellationToken,
) -> bool {
    if source == target {
        return views.contains_key(source);
    }
    let mut seen = HashSet::new();
    let mut pending = vec![source];
    while let Some(current) = pending.pop() {
        if cancel.check().is_err() {
            return false;
        }
        if !seen.insert(current) {
            continue;
        }
        let Some(view) = views.get(current) else {
            return false;
        };
        if view.parents.contains(target) {
            return true;
        }
        pending.extend(&view.parents);
    }
    false
}
