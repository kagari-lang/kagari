//! Preserve checked table proofs for current bodies and retained constructions.

use crate::source::lower::BoxingProofs;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    call_contracts::construction::evidence::{ConstructionSelection, ConstructionWitness},
    exec_types::InterfaceTableApplication,
    updates::{CallRequirement, UpdateError, UpdateEvidence},
};
use std::{
    collections::{HashMap, HashSet},
    slice,
};

pub(super) fn attach(
    evidence: &mut UpdateEvidence,
    proofs: &[BoxingProofs],
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    if proofs.is_empty() {
        return Ok(());
    }
    let mut by_app = HashMap::new();
    for proof in proofs {
        cancel.check()?;
        if proof.retained {
            for witness in &proof.witnesses {
                cancel.check()?;
                evidence
                    .selections
                    .push(CallRequirement::Construction(Box::new(witness.clone())));
            }
        } else {
            by_app.insert(&proof.application, &proof.witnesses);
        }
    }
    for body in &mut evidence.bodies {
        cancel.check()?;
        let calls = &mut body.requirement.calls;
        let mut apps = Vec::new();
        let mut carried = HashSet::new();
        for call in &*calls {
            cancel.check()?;
            match call {
                CallRequirement::Construction(witness) => {
                    carried.insert(witness.as_ref());
                    collect_apps(slice::from_ref(witness.as_ref()), &mut apps, cancel)?;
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
            cancel.check()?;
            if !seen.insert(app) {
                continue;
            }
            if let Some(proofs) = by_app.get(app) {
                collect_apps(proofs, &mut apps, cancel)?;
                for proof in *proofs {
                    cancel.check()?;
                    if carried.insert(proof) {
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
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    for witness in witnesses.iter().rev().flat_map(ConstructionWitness::tree) {
        cancel.check()?;
        if let ConstructionSelection::Declared { implementation, .. } = &witness.selection {
            apps.push(implementation);
        }
    }
    Ok(())
}
