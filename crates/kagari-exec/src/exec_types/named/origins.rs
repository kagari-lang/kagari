//! Verify explicit imported-local placement against authored callable contracts.

use crate::declarations::callable::CallableImplementation;
use crate::{
    decode_limits::{MAX_FUNCTIONS, MAX_TABLE_RECORDS},
    exec_types::{
        ConcreteFunctionIdentity,
        named::{
            FunctionOrigin, NamedContract, NamedDeclaration,
            verify::{SignatureScope, signature_matches_with_lookup},
        },
        proofs::ProofCatalog,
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
/// Inherited methods are verified separately against their implementation tables.
pub fn validate<'a, S: FunctionTypeFacts + 'a>(
    catalog: &ProofCatalog<'_>,
    origins: &[FunctionOrigin<ConcreteFunctionIdentity>],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
    functions: impl IntoIterator<Item = (&'a ConcreteFunctionIdentity, &'a S)>,
    lookup: impl Fn(DefinitionId) -> Option<&'a NamedDeclaration>,
) -> Result<(), TypeTransformError> {
    let invalid = TypeTransformError::InvalidContract;
    if origins.len() > MAX_FUNCTIONS {
        return Err(invalid);
    }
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
    let mut remaining = MAX_TABLE_RECORDS;
    for (identity, semantic) in functions {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        remaining = remaining.checked_sub(1).ok_or(invalid)?;
        let application;
        let signature_identity = if let Some(authored) = identity.relocated_local() {
            if !placements.remove(identity) {
                return Err(invalid);
            }
            let declaration = lookup(authored.clone()).ok_or(invalid)?;
            let NamedContract::Function(function) = &declaration.contract else {
                return Err(invalid);
            };
            let remaining_parameters = function
                .signature
                .generic_params
                .get(identity.arguments.len()..)
                .ok_or(invalid)?;
            let body_parameters = semantic
                .generic()
                .map_or(&[][..], |body| body.parameters.as_slice());
            if remaining_parameters != body_parameters
                || function.implementation != CallableImplementation::Script
                || function
                    .signature
                    .generic_params
                    .iter()
                    .any(|param| param.owner.authored() != Some(authored))
            {
                return Err(invalid);
            }
            application = ConcreteFunctionIdentity {
                generated: None,
                declaration: authored.clone(),
                arguments: identity.arguments.clone(),
            };
            &application
        } else {
            identity
        };
        if !signature_matches_with_lookup(
            SignatureScope::Linked(catalog),
            signature_identity,
            semantic,
            cancel,
            &lookup,
        ) {
            return Err(invalid);
        }
    }
    if !placements.is_empty() {
        return Err(invalid);
    }
    Ok(())
}
