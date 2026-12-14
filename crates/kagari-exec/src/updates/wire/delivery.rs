//! Delivery stores the source manifest in the enclosing graph and commits to
//! the complete evidence separately. Targets, capture-first parameters, captures
//! and actual instructions are recovered from the independently checked graph.
//! Pre-optimization recipes remain intact.

use super::values::{WireValue, charge_sequence};
use crate::{
    decode_limits,
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, InitializerCode,
        SourceRecord, StaticInitializer, UpdateEvidence,
        limits::{Budget, MAX_APPLICATIONS, UpdateError},
    },
};
use kagari_base::identity::wire::{DefinitionDecoding, DefinitionEncoding};
use kagari_types::{callable::Signature, ty::Ty};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct RetainedEvidence {
    #[serde(
        deserialize_with = "decode_limits::table",
        serialize_with = "decode_limits::write_table"
    )]
    sources: <Vec<SourceRecord> as WireValue>::Record,
    #[serde(
        deserialize_with = "decode_limits::functions",
        serialize_with = "decode_limits::write_functions"
    )]
    bodies: Vec<RetainedBody>,
    #[serde(
        deserialize_with = "decode_limits::table",
        serialize_with = "decode_limits::write_table"
    )]
    initializers: <Vec<StaticInitializer> as WireValue>::Record,
    #[serde(
        deserialize_with = "decode_limits::table",
        serialize_with = "decode_limits::write_table"
    )]
    selections: <Vec<CallRequirement> as WireValue>::Record,
}

#[derive(Serialize, Deserialize)]
struct RetainedBody {
    requirement: <BodyRequirement as WireValue>::Record,
    classification: <BodyClassification as WireValue>::Record,
    result: <Ty as WireValue>::Record,
    initializer_code: <Option<InitializerCode> as WireValue>::Record,
    actual_format: u32,
}

impl RetainedEvidence {
    pub fn encode(
        value: &UpdateEvidence,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        if value.bodies.len() > MAX_APPLICATIONS || value.targets.len() > MAX_APPLICATIONS {
            return Err(UpdateError::LimitExceeded);
        }
        budget.records(1)?;
        let sources = value.sources.encode_value(encoding, budget)?;
        charge_sequence(value.bodies.len(), budget)?;
        let bodies = value
            .bodies
            .iter()
            .map(|body| {
                budget.records(1)?;
                Ok(RetainedBody {
                    requirement: body.requirement.encode_value(encoding, budget)?,
                    classification: body.classification.encode_value(encoding, budget)?,
                    result: body.signature.result.encode_value(encoding, budget)?,
                    initializer_code: body.initializer_code.encode_value(encoding, budget)?,
                    actual_format: body.actual_format.encode_value(encoding, budget)?,
                })
            })
            .collect::<Result<_, UpdateError>>()?;
        Ok(Self {
            sources,
            bodies,
            initializers: value.initializers.encode_value(encoding, budget)?,
            selections: value.selections.encode_value(encoding, budget)?,
        })
    }

    /// This partial record has no admission authority. The consumer must restore
    /// the manifest and independently extract and reconcile the executable.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<UpdateEvidence, UpdateError> {
        budget.records(1)?;
        let sources = Vec::decode_value(self.sources, decoding, budget)?;
        charge_sequence(self.bodies.len(), budget)?;
        let bodies = self
            .bodies
            .into_iter()
            .map(|body| {
                budget.records(1)?;
                Ok(BodyRecord {
                    requirement: BodyRequirement::decode_value(body.requirement, decoding, budget)?,
                    classification: BodyClassification::decode_value(
                        body.classification,
                        decoding,
                        budget,
                    )?,
                    signature: Signature {
                        params: Vec::new(),
                        result: Ty::decode_value(body.result, decoding, budget)?,
                    },
                    captures: Vec::new(),
                    initializer_code: Option::decode_value(
                        body.initializer_code,
                        decoding,
                        budget,
                    )?,
                    actual_format: u32::decode_value(body.actual_format, decoding, budget)?,
                    actual_instructions: Vec::new(),
                })
            })
            .collect::<Result<_, UpdateError>>()?;
        Ok(UpdateEvidence {
            source_manifest: None,
            sources,
            bodies,
            initializers: Vec::decode_value(self.initializers, decoding, budget)?,
            targets: Vec::new(),
            selections: Vec::decode_value(self.selections, decoding, budget)?,
        })
    }
}
