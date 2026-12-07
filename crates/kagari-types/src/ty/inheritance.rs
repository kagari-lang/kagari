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
///
/// # Errors
/// Returns an error for invalid declaration contracts, exceeded ancestry/type
/// traversal limits, or cancellation.
pub fn interface_upcast_targets<'a>(
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
    lookup: &impl Fn(&DefinitionId) -> Option<TraitAncestry<'a>>,
) -> Result<Vec<NominalTy>, TypeTransformError> {
    let targets = trait_closure(interface, receiver, cancel, lookup)?;
    for target in &targets {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let contract = lookup(&target.declaration).ok_or(TypeTransformError::InvalidContract)?;
        if target.associated_types.len() != contract.associated_types.len()
            || contract.associated_types.iter().any(|output| {
                !output.generic_params.is_empty()
                    || !target.associated_types.contains_key(&output.declaration)
            })
        {
            return Err(TypeTransformError::InvalidContract);
        }
    }
    Ok(targets)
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
    let empty = TypeSubstitution::default();
    let root = empty.apply_nominal(interface, cancel)?;
    let receiver = empty.apply(receiver, cancel)?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![(root, Vec::<DefinitionId>::new())];
    let mut remaining = MAX_EDGES;
    while let Some((applied, mut path)) = pending.pop() {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if path.contains(&applied.declaration) || path.len() >= MAX_PATH || remaining == 0 {
            return Err(TypeTransformError::LimitExceeded);
        }
        remaining -= 1;
        if !seen.insert(applied.clone()) {
            continue;
        }
        if result.len() >= MAX_TRAITS {
            return Err(TypeTransformError::LimitExceeded);
        }
        let contract = lookup(&applied.declaration).ok_or(TypeTransformError::InvalidContract)?;
        if contract.generic_params.len() != applied.arguments.len() {
            return Err(TypeTransformError::InvalidContract);
        }
        if contract.supertraits.len() > remaining
            || pending.len() > remaining - contract.supertraits.len()
        {
            return Err(TypeTransformError::LimitExceeded);
        }
        let mut parameters = TypeSubstitution::default();
        for (parameter, argument) in contract.generic_params.iter().zip(&applied.arguments) {
            parameters.bind(&parameter.owner, parameter.position, argument);
        }
        let mut receivers = TypeSubstitution::default();
        receivers.bind_receiver(&applied.declaration, &receiver);
        path.push(applied.declaration.clone());
        for parent in contract.supertraits.iter().rev() {
            let parent = Ty::interface(empty.apply_nominal(parent, cancel)?);
            let parent = resolve_associated_outputs(
                &parent,
                &applied,
                &Ty::self_type(applied.declaration.clone()),
                cancel,
            )?;
            let parent = receivers.apply(&parent, cancel)?;
            let parent = parameters.apply(&parent, cancel)?;
            let TyKind::Trait(parent) = parent.into_kind() else {
                return Err(TypeTransformError::InvalidContract);
            };
            pending.push((parent, path.clone()));
        }
        result.push(applied);
    }
    Ok(result)
}
