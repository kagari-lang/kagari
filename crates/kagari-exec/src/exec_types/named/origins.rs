//! Verify explicit imported-local placement against authored callable contracts.

use crate::declarations::callable::CallableImplementation;
use crate::{
    exec_types::{
        ConcreteFunctionIdentity,
        named::{FunctionOrigin, NamedContract, NamedDeclaration, verify::signature_matches},
    },
    slots::FunctionTypeFacts,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_types::ty::substitution::TypeTransformError;
use std::collections::HashSet;

/// Verify a one-to-one link from relocated applications to reachable authored locals.
/// `lookup` must search only the receiving module's checked dependency closure.
/// Callers check local signatures and inherited methods in each module.
pub fn validate<'a, S: FunctionTypeFacts + 'a>(
    origins: &[FunctionOrigin<ConcreteFunctionIdentity>],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
    functions: impl IntoIterator<Item = (&'a ConcreteFunctionIdentity, &'a S)>,
    lookup: impl Fn(&DefinitionId) -> Option<&'a NamedDeclaration>,
) -> Result<(), TypeTransformError> {
    let invalid = TypeTransformError::InvalidContract;
    let mut placements = HashSet::new();
    for origin in origins {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if origin.placement.relocated_local() != Some(&origin.authored)
            || !origin.placement.valid_placement(module)
            || !placements.insert(&origin.placement)
        {
            return Err(invalid);
        }
    }
    for (identity, semantic) in functions {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let Some(authored) = identity.relocated_local() else {
            continue;
        };
        if !placements.remove(identity) {
            return Err(invalid);
        }
        let declaration = lookup(authored).ok_or(invalid)?;
        let NamedContract::Function(function) = &declaration.contract else {
            return Err(invalid);
        };
        if function.signature.generic_params.len() != identity.arguments.len()
            || function.implementation != CallableImplementation::Script
            || function
                .signature
                .generic_params
                .iter()
                .any(|param| param.owner.authored() != Some(authored))
        {
            return Err(invalid);
        }
        if !signature_matches(Some(declaration), identity, semantic, cancel) {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            return Err(invalid);
        }
    }
    if !placements.is_empty() {
        return Err(invalid);
    }
    Ok(())
}
