//! Static trait applications shared by declaration checking and portable
//! admission. Each caller supplies its own scoped proof search.

use crate::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use std::collections::BTreeMap;

/// Static lookup identifies a parent by declaration and inputs. Compatible
/// paths refine one candidate. Keep incompatible outputs as distinct
/// candidates so no traversal order can authorize an ambiguous operation.
/// Dynamic admission still checks every written parent independently.
pub fn merge(
    applications: Vec<NominalTy>,
    cancel: &CancellationToken,
) -> Result<Vec<NominalTy>, TypeTransformError> {
    if applications.len() < 2 {
        return Ok(applications);
    }
    let mut positions = BTreeMap::new();
    let mut groups = Vec::<Vec<NominalTy>>::new();
    for application in applications {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let key = (
            application.declaration.clone(),
            application.arguments.clone(),
        );
        let index = *positions.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push(application);
    }
    let mut merged = Vec::with_capacity(groups.len());
    for mut group in groups {
        group.sort_unstable();
        group.dedup();
        let mut selected = group[0].clone();
        let mut conflict = false;
        for other in group.iter().skip(1) {
            for (member, value) in &other.associated_types {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                if let Some(previous) = selected
                    .associated_types
                    .insert(member.clone(), value.clone())
                {
                    conflict |= previous != *value;
                } else {
                    check_refinement(&selected, cancel)?;
                }
            }
        }
        if conflict {
            // Keep complete alternatives until their dependencies reduce.
            // Merging only the first compatible pair depends on input order.
            merged.extend(group);
        } else {
            merged.push(selected);
        }
    }
    Ok(merged)
}

/// Inspect the declaration before substitution. A parameter or another
/// receiver that happens to become Self cannot establish this equation.
pub fn direct_sibling<'a>(
    owner: &DefinitionId,
    parameters: impl Iterator<Item = Ty>,
    value: &'a Ty,
) -> Option<&'a DefinitionId> {
    let TyKind::Projection {
        receiver,
        interface,
        member,
        arguments,
    } = value.kind()
    else {
        return None;
    };
    (matches!(receiver.kind(), TyKind::SelfType(id) if id == owner)
        && &interface.declaration == owner
        && interface.associated_types.is_empty()
        && interface.arguments.iter().cloned().eq(parameters)
        && arguments.is_empty())
    .then_some(member)
}

/// Only the inputs identify the projected application. Including the
/// equality being proved in the request would supply its own answer.
pub fn output_projection(
    bound: &NominalTy,
    receiver: &Ty,
    constraint: &NominalTy,
    actual: &Ty,
    output: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Ty, TypeTransformError> {
    let mut substitution = TypeSubstitution::for_owner(&bound.declaration, &bound.arguments);
    substitution.bind_receiver(&bound.declaration, receiver);
    let inputs = NominalTy {
        declaration: constraint.declaration.clone(),
        arguments: constraint.arguments.clone(),
        associated_types: Default::default(),
    };
    let inputs = substitution.apply_nominal(&inputs, cancel)?;
    Ok(Ty::new(TyKind::Projection {
        receiver: Box::new(actual.clone()),
        interface: Box::new(inputs),
        member: output.clone(),
        arguments: vec![],
    }))
}

/// Check the size of an application after adding a derived equality.
pub fn check_refinement(
    application: &NominalTy,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    if !application.is_unresolved() && !application.within_wire_limits(cancel) {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        return Err(TypeTransformError::LimitExceeded);
    }
    Ok(())
}
