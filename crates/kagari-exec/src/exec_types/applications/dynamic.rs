//! Dynamic admission for value positions, independently of declaration binders.
use crate::call_contracts::interface::dynamic_interface_valid;
use crate::declarations::TraitDef;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{
    GenericParam, Ty, TyKind,
    substitution::{MAX_TYPE_NODES, TypeTransformError},
};

pub(super) fn validate<'ty, 'declaration>(
    types: impl IntoIterator<Item = &'ty Ty>,
    lookup: &impl Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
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
        // Binder ownership is checked by declaration/body validation. Admission
        // preserves these already scoped parameters while rejecting erased Self.
        for interface in interfaces {
            if !dynamic_interface_valid(&parameters, interface, lookup, cancel)? {
                return Err(TypeTransformError::InvalidContract);
            }
        }
    }
    Ok(())
}
