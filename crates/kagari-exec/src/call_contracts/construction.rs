//! Closed interface construction obligations carried by executable bodies.
pub mod evidence;
pub mod requirements;
#[doc(hidden)]
pub mod wire;

use crate::{
    call_contracts::{
        construction::evidence::{ConstructionSelection, ConstructionWitness},
        evidence::EvidenceRef,
        interface::InterfaceCallContract,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::{NativeImport, callables::NativeCallableApplication},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{GenericParam, NominalTy, Ty, substitution::TypeTransformError};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

/// The construction-relevant part of an exact executable body.
pub struct ConstructionBody {
    pub identity: ConcreteFunctionIdentity,
    /// Exact bodies have no executable binders.
    pub parameters: Vec<GenericParam>,
    pub steps: Vec<ConstructionStep>,
}

pub enum ConstructionStep {
    Interface(InterfaceTableApplication),
    /// Capabilities explicitly selected at a call boundary, including empty traits.
    Evidence {
        operations: Vec<NativeCallableApplication>,
        constructions: Vec<ConstructionWitness>,
    },
    Call {
        body: ConcreteFunctionIdentity,
        arguments: Vec<Ty>,
    },
    Dispatch(InterfaceCallContract),
}

/// A retained concrete interface slot and the exact body it can enter.
pub struct ConstructionMethod {
    pub interface: NominalTy,
    pub receiver: Ty,
    pub slot: u32,
    pub body: ConcreteFunctionIdentity,
    pub parameters: Vec<GenericParam>,
    pub arguments: Vec<Ty>,
}

/// Extract an installed native entry's declared result conversion.
pub fn native_construction(import: &NativeImport) -> Option<ConstructionBody> {
    if import.result_adapter.is_none() && import.callables.is_empty() {
        return None;
    }
    let mut steps = vec![ConstructionStep::Evidence {
        operations: import.callables.clone(),
        constructions: vec![],
    }];
    if let Some(adapter) = &import.result_adapter {
        steps.push(ConstructionStep::Interface(adapter.implementation.clone()));
    }
    Some(ConstructionBody {
        identity: import.instance.clone(),
        parameters: vec![],
        steps,
    })
}

/// Collect exact table applications in deterministic executable inventory order.
/// Every body is already closed, so the inventory itself covers the callees of
/// named and dynamic calls. This pass never searches for implementations.
pub fn closed_constructions<'a>(
    bodies: &'a [ConstructionBody],
    methods: &[ConstructionMethod],
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<InterfaceTableApplication>, TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    if bodies.len() > limit {
        return Err(TypeTransformError::LimitExceeded);
    }
    let mut instances = HashSet::new();
    let mut results = Vec::new();
    let mut remember = |instance: &'a InterfaceTableApplication| {
        if !instance.key.valid()
            || instance.arguments.len() > 4096
            || !instance
                .arguments
                .iter()
                .all(|ty| ty.is_concrete() && ty.within_wire_limits())
        {
            return Err(TypeTransformError::InvalidContract);
        }
        if instances.insert(instance) {
            if results.len() >= limit {
                return Err(TypeTransformError::LimitExceeded);
            }
            results.push(instance.clone());
        }
        Ok(())
    };
    for method in methods {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if !method.parameters.is_empty() || !method.arguments.is_empty() {
            return Err(TypeTransformError::InvalidContract);
        }
    }
    for body in bodies {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if !body.parameters.is_empty() || !body.identity.arguments.iter().all(Ty::is_concrete) {
            return Err(TypeTransformError::InvalidContract);
        }

        for step in &body.steps {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            match step {
                ConstructionStep::Evidence {
                    operations,
                    constructions,
                } => {
                    visit_constructions(operations, constructions, limit, cancel, &mut remember)?;
                }
                ConstructionStep::Interface(instance) => remember(instance)?,
                ConstructionStep::Call { body, arguments }
                    if arguments.is_empty() && body.arguments.iter().all(Ty::is_concrete) => {}
                ConstructionStep::Dispatch(call)
                    if call.receiver.is_none() && call.arguments.is_empty() => {}
                _ => return Err(TypeTransformError::InvalidContract),
            }
        }
    }
    Ok(results)
}

fn visit_constructions<'a>(
    operations: &'a [NativeCallableApplication],
    constructions: &'a [ConstructionWitness],
    limit: usize,
    cancel: &CancellationToken,
    remember: &mut impl FnMut(&'a InterfaceTableApplication) -> Result<(), TypeTransformError>,
) -> Result<(), TypeTransformError> {
    if operations.len().saturating_add(constructions.len()) > limit {
        return Err(TypeTransformError::LimitExceeded);
    }
    let mut pending: Vec<_> = operations
        .iter()
        .map(EvidenceRef::Operation)
        .chain(constructions.iter().map(EvidenceRef::Construction))
        .map(|node| (node, 0))
        .collect();
    let mut count = 0;
    while let Some((node, depth)) = pending.pop() {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        count += 1;
        if count > limit || depth > 64 {
            return Err(TypeTransformError::LimitExceeded);
        }
        if let EvidenceRef::Construction(ConstructionWitness {
            selection: ConstructionSelection::Declared { implementation, .. },
            ..
        }) = node
        {
            remember(implementation)?;
        }
        let (operations, constructions) = node.children();
        let remaining = limit - count - pending.len();
        if operations.len().saturating_add(constructions.len()) > remaining {
            return Err(TypeTransformError::LimitExceeded);
        }
        pending.extend(
            operations
                .iter()
                .map(|child| (EvidenceRef::Operation(child), depth + 1)),
        );
        pending.extend(
            constructions
                .iter()
                .map(|child| (EvidenceRef::Construction(child), depth + 1)),
        );
    }
    Ok(())
}
