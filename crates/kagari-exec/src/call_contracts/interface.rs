//! Dynamic MIR calls identify a closed value view and an ordered slot.
use crate::{
    declarations::{FnDecl, TraitDef},
    exec_types::identity::last_segment,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    callable::Signature,
    ty::{
        GenericParam, NominalTy, Ty,
        substitution::{TypeSubstitution, TypeTransformError, resolve_associated_outputs},
        validation::types_in_scope,
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InterfaceCallContract {
    pub interface: NominalTy,
    pub method_slot: u32,
}

/// Check the declaration's own dynamic surface. Sema checks inheritance and
/// supplies the concrete parent edges. MIR validates the resulting graph.
pub(crate) fn dynamic_interface_valid<'a>(
    parameters: &[GenericParam],
    interface: &NominalTy,
    lookup: &impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    let Some(contract) = lookup(&interface.declaration) else {
        return Ok(false);
    };
    if !types_in_scope([&Ty::interface(interface.clone())], parameters, cancel)
        || !surface_matches(interface, contract)
    {
        return Ok(false);
    }
    for slot in 0..contract.methods.len() {
        if !has_receiver(&contract.methods[slot], &interface.declaration) {
            return Ok(false);
        }
        let signature = applied_slot(interface, contract, slot, cancel)?;
        for ty in signature.params.iter().chain([&signature.result]) {
            // Another concrete argument can still have a projected output.
            // MIR checks its resolved slot. Self must never escape erasure.
            if parameters.is_empty() && ty.contains_projection() {
                if ty.contains_self_type()
                    || ty.contains_parameter()
                    || ty.is_unresolved()
                    || !ty.within_wire_limits()
                {
                    return Ok(false);
                }
            } else if !types_in_scope([ty], parameters, cancel) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn surface_matches(interface: &NominalTy, contract: &TraitDef) -> bool {
    let id = &interface.declaration;
    id.depth() == 1
        && last_segment(id).is_some_and(|part| {
            part.kind == DefinitionKind::Trait && part.occurrence == 0 && part.name == contract.name
        })
        && contract.generic_params.len() == interface.arguments.len()
        && contract.associated_consts.is_empty()
        && interface.associated_types.len() == contract.associated_types.len()
        && contract.associated_types.iter().all(|member| {
            member.generic_params.is_empty()
                && interface.associated_types.contains_key(&member.declaration)
        })
}

fn has_receiver(method: &FnDecl, id: &DefinitionId) -> bool {
    method.signature.generic_params.is_empty()
        && method
            .signature
            .params
            .first()
            .is_some_and(|param| param.name == "self" && param.ty == Ty::self_type(id.clone()))
}

/// Apply the known trait arguments and bound outputs of a single MIR slot.
/// The signature excludes the receiver. Any remaining projection belongs
/// to Sema. Consumers compare the surrounding structure with the closed slot.
pub fn slot_template(
    interface: &NominalTy,
    contract: &TraitDef,
    slot: usize,
    cancel: &CancellationToken,
) -> Result<Signature, TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    if !surface_matches(interface, contract)
        || !contract
            .methods
            .get(slot)
            .is_some_and(|method| has_receiver(method, &interface.declaration))
    {
        return Err(TypeTransformError::InvalidContract);
    }
    applied_slot(interface, contract, slot, cancel)
}

fn applied_slot(
    interface: &NominalTy,
    contract: &TraitDef,
    slot: usize,
    cancel: &CancellationToken,
) -> Result<Signature, TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    let method = contract
        .methods
        .get(slot)
        .ok_or(TypeTransformError::InvalidContract)?;
    let mut substitution = TypeSubstitution::default();
    for (parameter, argument) in contract.generic_params.iter().zip(&interface.arguments) {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    let receiver = Ty::self_type(interface.declaration.clone());
    let apply = |ty: &Ty| {
        resolve_associated_outputs(
            &substitution.apply(ty, cancel)?,
            interface,
            &receiver,
            cancel,
        )
    };
    let params = method
        .signature
        .params
        .iter()
        .skip(1)
        .map(|parameter| apply(&parameter.ty))
        .collect::<Result<_, _>>()?;
    Ok(Signature {
        params,
        result: apply(&method.signature.return_type)?,
    })
}

mod references;

#[cfg(test)]
mod tests;
