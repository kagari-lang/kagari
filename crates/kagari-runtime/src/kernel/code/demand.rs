//! Publication-only history of the routes independently checked by Compact admission.
mod coverage;

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_bytecode::compact::{program::CompactProgram, verify::VerifiedVTableAbi};
use kagari_exec::{
    exec_types::named::{NamedDeclaration, correspondence::DeclarationCorrespondence},
    updates::{
        BodyRecord, DemandEnvelope, UpdateEvidence,
        demands::{Coverage, Publication, check_coverage, publication_demands, union_demands},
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

/// A transient view of an admitted publication for the shared walker. The
/// walker reads body classifications, requirements, targets and selections;
/// source provenance and canonical instructions are not part of this projection.
pub(super) struct PublicationDemands(UpdateEvidence);

impl PublicationDemands {
    pub(super) fn project(
        evidence: &UpdateEvidence,
        projection: &Projection,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut bodies = Vec::with_capacity(evidence.bodies.len());
        for body in &evidence.bodies {
            bodies.push(BodyRecord {
                requirement: projection.normalize(&body.requirement, cancel)?,
                classification: projection.normalize(&body.classification, cancel)?,
                signature: projection.normalize(&body.signature, cancel)?,
                captures: projection.normalize(&body.captures, cancel)?,
                format: body.format,
                instructions: Vec::new(),
                actual_format: body.actual_format,
                actual_instructions: Vec::new(),
            });
        }
        Ok(Self(UpdateEvidence {
            source_manifest: None,
            sources: Vec::new(),
            initializers: Vec::new(),
            bodies,
            targets: projection.normalize(&evidence.targets, cancel)?,
            selections: projection.normalize(&evidence.selections, cancel)?,
        }))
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
            let published = publication_demands(&self.0, &mut budget)?;
            let envelope = union_demands(&plan.history, &published, &mut budget)?;
            let coverage = CoverageFacts::project(
                program,
                vtable_abis,
                native_imports,
                &plan.candidate,
                &mut budget,
                cancel,
            )?;
            let catalog = coverage.catalog(cancel)?;
            check_coverage(
                &envelope,
                &Coverage {
                    publication: Publication::Evidence(&self.0),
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
