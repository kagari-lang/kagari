//! Publication-only history of the routes independently checked by Compact admission.
mod coverage;

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_bytecode::{program::CompactProgram, verify::VerifiedVTableAbi};
use kagari_exec::{
    exec_types::named::{NamedDeclaration, correspondence::DeclarationCorrespondence},
    updates::{
        CallRequirement, CurrentTarget, DemandEnvelope, UpdateEvidence,
        demands::{Coverage, DemandBody, Publication, check_coverage},
        limits::{Budget, UpdateError},
    },
};

use self::coverage::CoverageFacts;
use super::{
    LinkError,
    native::NativeAdmission,
    reload::{Projection, ReloadFacts, ReloadPlan},
};

/// The envelope uses comparison IDs, never executable slots. Keep normalized
/// implementation headers so the next pair can re-import it by meaning, even
/// when the authored occurrences have changed or been coalesced.
#[derive(Debug)]
pub(super) struct RetainedDemands {
    envelope: DemandEnvelope,
    headers: Vec<NamedDeclaration>,
}

impl RetainedDemands {
    pub(super) fn for_lowering(&self) -> (&DemandEnvelope, &[NamedDeclaration]) {
        (&self.envelope, &self.headers)
    }

    pub(super) fn import(
        &self,
        correspondence: &mut DeclarationCorrespondence,
        cancel: &CancellationToken,
    ) -> Result<DemandEnvelope, DefinitionReferenceError> {
        correspondence.import(&self.envelope, self.headers.iter().cloned(), cancel)
    }
}

/// Only the checked calls and target inventory need correspondence mapping.
pub(super) struct PublicationDemands {
    bodies: Vec<DemandBody>,
    targets: Vec<CurrentTarget>,
    selections: Vec<CallRequirement>,
}

impl PublicationDemands {
    pub(super) fn project(
        evidence: &UpdateEvidence,
        projection: &Projection,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut bodies = Vec::with_capacity(evidence.bodies.len());
        for body in &evidence.bodies {
            bodies.push(DemandBody {
                requirement: projection.normalize(&body.requirement, cancel)?,
                classification: projection.normalize(&body.classification, cancel)?,
            });
        }
        Ok(Self {
            bodies,
            targets: projection.normalize(&evidence.targets, cancel)?,
            selections: projection.normalize(&evidence.selections, cancel)?,
        })
    }

    pub(super) fn check(
        self,
        program: &CompactProgram,
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        native_imports: &[Box<[NativeAdmission]>],
        facts: &ReloadFacts,
        plan: ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<RetainedDemands, LinkError> {
        let snapshot = || {
            let mut budget = Budget::new(Default::default(), cancel)?;
            let coverage = CoverageFacts::project(
                program,
                vtable_abis,
                native_imports,
                &plan.candidate,
                &mut budget,
                cancel,
            )?;
            let catalog = coverage.catalog(cancel)?;
            let envelope = check_coverage(
                &plan.history,
                &Coverage {
                    publication: Publication {
                        bodies: self
                            .bodies
                            .iter()
                            .map(|body| (&body.requirement, &body.classification))
                            .collect(),
                        targets: Some(&self.targets),
                        selections: &self.selections,
                    },
                    methods: &coverage.methods,
                    constructions: &coverage.constructions,
                    layouts: &coverage.layouts,
                    natives: &coverage.natives,
                },
                &catalog,
                &mut budget,
            )?;
            let mut headers = Vec::new();
            let mut seen = HashSet::new();
            // Declaration preservation has checked that the candidate still
            // supplies the semantic owners needed by the historical routes.
            for header in facts.implementation_headers() {
                budget.visit()?;
                let header = plan.candidate.normalize(header, cancel)?;
                if seen.insert(header.declaration.clone()) {
                    headers.push(header);
                }
            }
            Ok(RetainedDemands { envelope, headers })
        };
        snapshot().map_err(|error| match error {
            UpdateError::Cancelled => LinkError::Cancelled,
            error => LinkError::RetainedDemand(error),
        })
    }
}
