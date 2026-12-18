//! Dynamic admission for value positions in executable records and declarations.
use crate::call_contracts::interface::dynamic_interface_valid;
use crate::{declarations::TraitDef, exec_types::proofs::ProofCatalog};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{
    GenericParam, Ty, TyKind,
    substitution::{MAX_TYPE_NODES, TypeSubstitution, TypeTransformError},
    validation::{Parameters, type_valid},
};

pub(super) fn validate_declared<'ty, 'binder, 'declaration>(
    types: impl IntoIterator<Item = &'ty Ty>,
    parameters: impl IntoIterator<Item = &'binder GenericParam>,
    self_owner: Option<&DefinitionId>,
    lookup: &impl Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    proofs: Option<&ProofCatalog<'_>>,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    let mut scope = Parameters::new();
    for parameter in parameters {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if scope.len() >= MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        let owner = parameter
            .owner
            .authored()
            .ok_or(TypeTransformError::InvalidContract)?;
        if !scope.insert((owner.clone(), parameter.position)) {
            return Err(TypeTransformError::InvalidContract);
        }
    }
    // Abstract the enclosing Self only after checking the authored scope. The
    // fresh parameter cannot bind an erased Self introduced by the nested
    // interface's own methods, even when both traits have the same identity.
    let abstract_self = self_owner
        .map(|owner| {
            let position = scope.len();
            if scope.contains(&(owner.clone(), position)) {
                return Err(TypeTransformError::InvalidContract);
            }
            Ok(Ty::parameter(GenericParam {
                owner: owner.into(),
                position,
            }))
        })
        .transpose()?;
    let mut substitution = TypeSubstitution::default();
    if let (Some(owner), Some(abstract_self)) = (self_owner, &abstract_self) {
        substitution.bind_receiver(owner, abstract_self);
    }
    for ty in types {
        if !type_valid(ty, &scope, self_owner, cancel) {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            return Err(TypeTransformError::InvalidContract);
        }
        if !ty.contains_interface() {
            continue;
        }
        if self_owner.is_some() && ty.contains_self_type() {
            let applied = substitution.apply(ty, cancel)?;
            validate([&applied], lookup, proofs, cancel)?;
        } else {
            validate([ty], lookup, proofs, cancel)?;
        }
    }
    Ok(())
}

pub(super) fn validate<'ty, 'declaration>(
    types: impl IntoIterator<Item = &'ty Ty>,
    lookup: &impl Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    proofs: Option<&ProofCatalog<'_>>,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    for root in types {
        let mut pending = vec![root];
        let mut interfaces = vec![];
        let mut parameters = vec![];
        let mut remaining = MAX_TYPE_NODES;
        while let Some(ty) = pending.pop() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            remaining = remaining
                .checked_sub(1)
                .ok_or(TypeTransformError::LimitExceeded)?;
            match ty.kind() {
                TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                    return Err(TypeTransformError::InvalidContract);
                }
                TyKind::Trait(interface) => {
                    interfaces.push(interface);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                }
                TyKind::Struct(nominal) | TyKind::Enum(nominal) | TyKind::NativeObject(nominal) => {
                    pending.extend(&nominal.arguments);
                    pending.extend(nominal.associated_types.values());
                }
                TyKind::Projection {
                    receiver,
                    interface,
                    arguments,
                    ..
                } => {
                    // The projection's trait names a static contract, not a value.
                    pending.push(receiver);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                    pending.extend(arguments);
                }
                TyKind::Parameter(GenericParam { owner, position }) => {
                    let parameter = GenericParam {
                        owner: owner.clone(),
                        position: *position,
                    };
                    if !parameters.contains(&parameter) {
                        parameters.push(parameter);
                    }
                }
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

                TyKind::Builtin(_) | TyKind::Host(_) | TyKind::SelfType(_) => {}
            }
            if pending.len() > remaining {
                return Err(TypeTransformError::LimitExceeded);
            }
        }
        // Scope validation has already admitted these parameters; using the
        // ones present keeps concrete types closed even inside generic signatures.
        for interface in interfaces {
            if !dynamic_interface_valid(&parameters, interface, lookup, proofs, cancel)? {
                return Err(TypeTransformError::InvalidContract);
            }
        }
    }
    Ok(())
}
