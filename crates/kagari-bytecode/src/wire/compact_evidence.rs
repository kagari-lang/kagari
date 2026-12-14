//! Retained declarations and one independent commitment to the producer's
//! complete evidence. Never derive the commitment from the delivered words.

use super::{Error, Input, Output, evidence_budget, evidence_error};
use crate::{evidence, program::CompactProgram};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use kagari_exec::{
    source::manifest::SourceManifest,
    updates::{
        UpdateEvidence,
        wire::{UpdateEvidenceRecord, delivery::RetainedEvidence},
    },
};

pub(super) fn visit_retained(
    evidence: &UpdateEvidence,
    visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    evidence.sources.visit_definition_ids(visit, cancel)?;
    for body in &evidence.bodies {
        check_cancel(cancel)?;
        body.requirement.visit_definition_ids(visit, cancel)?;
        body.classification.visit_definition_ids(visit, cancel)?;
        body.signature.result.visit_definition_ids(visit, cancel)?;
        if let Some(initializer) = &body.initializer_code {
            initializer.visit_definition_ids(visit, cancel)?;
        }
    }
    evidence.initializers.visit_definition_ids(visit, cancel)?;
    evidence.selections.visit_definition_ids(visit, cancel)
}

pub(super) fn encode(
    program: &CompactProgram,
    encoding: &DefinitionEncoding,
    out: &mut Output<'_>,
) -> Result<(), Error> {
    let evidence = &program.update_evidence;
    let digest = {
        let mut hasher = evidence::commitment();
        UpdateEvidenceRecord::account(
            evidence,
            &mut evidence_budget(out.cancel)?,
            Some(&mut hasher),
        )
        .map_err(evidence_error)?;
        *hasher.finalize().as_bytes()
    };
    out.record(
        &RetainedEvidence::encode(evidence, encoding, &mut evidence_budget(out.cancel)?)
            .map_err(evidence_error)?,
    )?;
    out.record(&digest)
}

pub(super) fn decode(
    input: &mut Input<'_, '_>,
    definitions: &DefinitionDecoding,
    source: Option<&SourceManifest>,
) -> Result<(UpdateEvidence, [u8; 32]), Error> {
    let mut evidence = input
        .record::<RetainedEvidence>()?
        .decode(definitions, &mut evidence_budget(input.cancel)?)
        .map_err(evidence_error)?;
    evidence.source_manifest = source.cloned();
    Ok((evidence, input.record()?))
}
