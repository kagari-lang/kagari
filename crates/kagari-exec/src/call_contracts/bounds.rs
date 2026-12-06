//! Declaration-derived bounds shared by method and construction capabilities.
use crate::declarations::TraitDef;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{
    GenericBound, Ty, TyKind, inheritance,
    substitution::{TypeSubstitution, TypeTransformError, resolve_associated_outputs},
};

/// Expand parents and immediate non-generic associated constraints once.
/// This is finite declaration traversal; associated bounds do not recursively expand.
pub(crate) fn expanded_bounds<'a>(
    bounds: &[GenericBound],
    lookup: &impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    cancel: &CancellationToken,
) -> Result<Vec<GenericBound>, TypeTransformError> {
    if bounds.len() > 4096 || bounds.iter().any(|bound| bound.constraints.len() > 4096) {
        return Err(TypeTransformError::LimitExceeded);
    }
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    // A bound also promises its immediate associated-type contracts. In
    // particular Iterable supplies the selected next for its Iter projection.
    let copier = TypeSubstitution::default();
    let mut expanded = bounds
        .iter()
        .map(|bound| {
            Ok(GenericBound {
                ty: copier.apply(&bound.ty, cancel)?,
                constraints: bound
                    .constraints
                    .iter()
                    .map(|interface| copier.apply_nominal(interface, cancel))
                    .map(|result| {
                        result.map(|mut interface| {
                            interface.remove_identity_outputs(&bound.ty);
                            interface
                        })
                    })
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect::<Result<Vec<_>, TypeTransformError>>()?;
    let declared = expanded.clone();
    let ancestry = |id: &DefinitionId| lookup(id).map(TraitDef::ancestry);
    for bound in &declared {
        for interface in &bound.constraints {
            for interface in inheritance::trait_closure(interface, &bound.ty, cancel, &ancestry)? {
                let contract =
                    lookup(&interface.declaration).ok_or(TypeTransformError::InvalidContract)?;
                let mut substitution = TypeSubstitution::default();
                substitution.bind_receiver(&interface.declaration, &bound.ty);
                for (parameter, argument) in
                    contract.generic_params.iter().zip(&interface.arguments)
                {
                    substitution.bind(&parameter.owner, parameter.position, argument);
                }
                for member in &contract.associated_types {
                    if !member.generic_params.is_empty() || member.bounds.is_empty() {
                        continue;
                    }
                    let apply = |ty: &Ty| {
                        resolve_associated_outputs(
                            &substitution.apply(ty, cancel)?,
                            &interface,
                            &bound.ty,
                            cancel,
                        )
                    };
                    let receiver = apply(&Ty::new(TyKind::Projection {
                        receiver: Box::new(Ty::self_type(interface.declaration.clone())),
                        interface: Box::new(interface.clone()),
                        member: member.declaration.clone(),
                        arguments: vec![],
                    }))?;
                    let constraints = member
                        .bounds
                        .iter()
                        .map(|required| {
                            let TyKind::Trait(required) =
                                apply(&Ty::interface(required.clone()))?.into_kind()
                            else {
                                return Err(TypeTransformError::InvalidContract);
                            };
                            Ok(required)
                        })
                        .collect::<Result<_, _>>()?;
                    expanded.push(GenericBound {
                        ty: receiver,
                        constraints,
                    });
                    if expanded.len() > 4096 {
                        return Err(TypeTransformError::LimitExceeded);
                    }
                }
            }
        }
    }
    Ok(expanded)
}
