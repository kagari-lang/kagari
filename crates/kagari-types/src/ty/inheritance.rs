//! Applied trait ancestry over checked, scoped declaration contracts.
use crate::{
    declaration::AssociatedTypeDef,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError, resolve_associated_outputs},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use std::collections::HashSet;

const MAX_TRAITS: usize = 4_096;
const MAX_PATH: usize = 64;
const MAX_EDGES: usize = 100_000;

/// Borrowed shape of a trait declaration needed to compute its applied ancestry.
#[derive(Debug, Clone, Copy)]
pub struct TraitAncestry<'a> {
    pub generic_params: &'a [GenericParam],
    pub supertraits: &'a [NominalTy],
    pub associated_types: &'a [AssociatedTypeDef],
}

/// Exact checked upcast targets, including the source interface itself.
/// Every target must bind exactly its declaration's associated outputs.
/// Resolve projected parents in the caller's proof scope before assigning
/// positions. Two paths to the same resolved view share its first position.
///
/// # Errors
/// Returns an error for invalid declaration contracts, exceeded ancestry/type
/// traversal limits, or cancellation.
pub fn interface_upcast_targets<'a>(
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
    lookup: &impl Fn(&DefinitionId) -> Option<TraitAncestry<'a>>,
    normalize: &impl Fn(&Ty) -> Result<Ty, TypeTransformError>,
) -> Result<Vec<NominalTy>, TypeTransformError> {
    walk(interface, receiver, cancel, lookup, |target, contract| {
        if target.associated_types.len() != contract.associated_types.len()
            || contract.associated_types.iter().any(|output| {
                !output.generic_params.is_empty()
                    || !target.associated_types.contains_key(&output.declaration)
            })
        {
            return Err(TypeTransformError::InvalidContract);
        }
        if !target
            .arguments
            .iter()
            .chain(target.associated_types.values())
            .any(Ty::contains_projection)
        {
            return Ok(target);
        }
        let TyKind::Trait(resolved) = normalize(&Ty::interface(target))?.into_kind() else {
            return Err(TypeTransformError::InvalidContract);
        };
        Ok(resolved)
    })
}

/// Preserve applied arguments and associated bindings while walking supertraits.
/// Declaration cycles fail even when they change arguments. Diamond paths to the
/// same application are deduplicated; distinct applications retain their identity.
pub fn trait_closure<'a>(
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
    lookup: &impl Fn(&DefinitionId) -> Option<TraitAncestry<'a>>,
) -> Result<Vec<NominalTy>, TypeTransformError> {
    walk(interface, receiver, cancel, lookup, |target, _| Ok(target))
}

fn walk<'a>(
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
    lookup: &impl Fn(&DefinitionId) -> Option<TraitAncestry<'a>>,
    prepare: impl Fn(NominalTy, TraitAncestry<'a>) -> Result<NominalTy, TypeTransformError>,
) -> Result<Vec<NominalTy>, TypeTransformError> {
    let empty = TypeSubstitution::default();
    let root = empty.apply_nominal(interface, cancel)?;
    let receiver = empty.apply(receiver, cancel)?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut path = Vec::new();
    let mut pending = vec![Some(root)];
    let mut remaining = MAX_EDGES;
    while let Some(event) = pending.pop() {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let Some(applied) = event else {
            path.pop();
            continue;
        };
        if path.contains(&applied.declaration) || path.len() >= MAX_PATH || remaining == 0 {
            return Err(TypeTransformError::LimitExceeded);
        }
        remaining -= 1;
        let contract = lookup(&applied.declaration).ok_or(TypeTransformError::InvalidContract)?;
        if contract.generic_params.len() != applied.arguments.len() {
            return Err(TypeTransformError::InvalidContract);
        }
        // Parent substitutions and diamond identity must use the same view.
        let applied = prepare(applied, contract)?;
        if !seen.insert(applied.clone()) {
            continue;
        }
        if result.len() >= MAX_TRAITS {
            return Err(TypeTransformError::LimitExceeded);
        }
        if contract.supertraits.len() > remaining
            || pending.len() - path.len() > remaining - contract.supertraits.len()
        {
            return Err(TypeTransformError::LimitExceeded);
        }
        // One leave marker per active declaration, excluded from edge accounting.
        path.push(applied.declaration.clone());
        pending.push(None);
        for parent in immediate_parents(&applied, contract, &receiver, cancel)?
            .into_iter()
            .rev()
        {
            pending.push(Some(parent));
        }
        result.push(applied);
    }
    Ok(result)
}

/// Apply one declaration's ordered direct edges. Used both by source ancestry
/// and when emitting explicit parent rows for a closed dispatch view.
pub fn immediate_parents(
    applied: &NominalTy,
    contract: TraitAncestry<'_>,
    receiver: &Ty,
    cancel: &CancellationToken,
) -> Result<Vec<NominalTy>, TypeTransformError> {
    if contract.generic_params.len() != applied.arguments.len()
        || contract.supertraits.len() > MAX_EDGES
    {
        return Err(TypeTransformError::InvalidContract);
    }
    let empty = TypeSubstitution::default();
    let mut parameters = TypeSubstitution::default();
    for (parameter, argument) in contract.generic_params.iter().zip(&applied.arguments) {
        parameters.bind(&parameter.owner, parameter.position, argument);
    }
    let mut receivers = TypeSubstitution::default();
    receivers.bind_receiver(&applied.declaration, receiver);
    let mut output = Vec::with_capacity(contract.supertraits.len());
    for parent in contract.supertraits {
        let parent = Ty::interface(empty.apply_nominal(parent, cancel)?);
        // Match projections against the applied view, including its arguments.
        let parent = parameters.apply(&parent, cancel)?;
        let parent = resolve_associated_outputs(
            &parent,
            applied,
            &Ty::self_type(applied.declaration.clone()),
            cancel,
        )?;
        let parent = receivers.apply(&parent, cancel)?;
        let TyKind::Trait(parent) = parent.into_kind() else {
            return Err(TypeTransformError::InvalidContract);
        };
        output.push(parent);
    }
    Ok(output)
}
