//! Preserve checked table proofs for current bodies and retained constructions.

use crate::source::lower::BoxingProofs;
use kagari_exec::{
    call_contracts::construction::evidence::{ConstructionSelection, ConstructionWitness},
    exec_types::InterfaceTableApplication,
    updates::{
        CallRequirement, DemandEnvelope, UpdateEvidence,
        limits::{Budget, UpdateError},
    },
};
use std::{
    collections::{HashMap, HashSet},
    slice,
};

/// The last MakeInterface can disappear while a retained caller still needs
/// the table. Keep its imported demand independent of the new body graph.
/// Linked admission rechecks the entire witness against this candidate.
pub(super) fn retain_constructions(
    evidence: &mut UpdateEvidence,
    retained: &DemandEnvelope,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    let mut demands = HashSet::new();
    for call in &retained.requirements {
        budget.visit()?;
        if let CallRequirement::Construction(witness) = call {
            demands.insert(witness);
        }
    }
    if demands.is_empty() {
        return Ok(());
    }
    for call in evidence.preserved_calls() {
        budget.visit()?;
        if let CallRequirement::Construction(witness) = call {
            demands.remove(witness);
        }
    }
    // Preserve first-publication order even when two imported identities coalesce.
    for call in &retained.requirements {
        if demands.is_empty() {
            break;
        }
        budget.visit()?;
        if let CallRequirement::Construction(witness) = call
            && demands.remove(witness)
        {
            budget.records(1)?;
            evidence.selections.push(call.clone());
        }
    }
    Ok(())
}

pub(super) fn attach(
    evidence: &mut UpdateEvidence,
    proofs: &[BoxingProofs],
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    if proofs.is_empty() {
        return Ok(());
    }
    let mut by_app = HashMap::new();
    for proof in proofs {
        budget.visit()?;
        by_app.insert(&proof.application, &proof.witnesses);
    }
    for body in &mut evidence.bodies {
        budget.visit()?;
        let calls = &mut body.requirement.calls;
        let mut apps = Vec::new();
        let mut carried = HashSet::new();
        for call in &*calls {
            budget.visit()?;
            match call {
                CallRequirement::Construction(witness) => {
                    carried.insert(witness.as_ref());
                    collect_apps(slice::from_ref(witness.as_ref()), &mut apps, budget)?;
                }
                CallRequirement::Interface(call) => {
                    collect_apps(&call.constructions, &mut apps, budget)?;
                }
                CallRequirement::Native(witness) => {
                    if let Some(adapter) = &witness.import.result_adapter {
                        apps.push(&adapter.implementation);
                    }
                }
                _ => {}
            }
        }
        let mut additional = Vec::new();
        let mut seen = HashSet::new();
        while let Some(app) = apps.pop() {
            budget.visit()?;
            if !seen.insert(app) {
                continue;
            }
            if let Some(proofs) = by_app.get(app) {
                collect_apps(proofs, &mut apps, budget)?;
                for proof in *proofs {
                    budget.visit()?;
                    if carried.insert(proof) {
                        budget.records(1)?;
                        additional.push(CallRequirement::Construction(Box::new(proof.clone())));
                    }
                }
            }
        }
        // Keep original call indices and witnesses: the extra edges are for
        // admitting the supplier's table and its upcast views, not call sites.
        calls.extend(additional);
    }
    Ok(())
}

pub(super) fn collect_apps<'a>(
    witnesses: &'a [ConstructionWitness],
    apps: &mut Vec<&'a InterfaceTableApplication>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    for witness in witnesses.iter().rev().flat_map(ConstructionWitness::tree) {
        budget.visit()?;
        if let ConstructionSelection::Declared { implementation, .. } = &witness.selection {
            apps.push(implementation);
        }
    }
    Ok(())
}
