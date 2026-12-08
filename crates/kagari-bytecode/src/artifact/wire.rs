//! KBC file records and canonical fingerprints share one explicit ID conversion.
mod calls;
mod envelope;
mod function;
pub(crate) mod instruction;
mod interface;
mod module;

use crate::{
    artifact::{
        KbcArtifact,
        wire::{
            envelope::KbcArtifactRecord,
            module::{BytecodeModuleRecord, BytecodeProgramRecord},
        },
    },
    module::BytecodeModule,
    program::BytecodeProgram,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{
            DefinitionEncoding, MAX_PORTABLE_IDENTITY_RECORDS, PortableDefinitionError,
            PortableDefinitionTable,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// File-local identity dictionary plus unverified artifact facts.
#[derive(Serialize, Deserialize)]
pub(super) struct ArtifactEnvelope {
    records: KbcArtifactRecord,
    definitions: PortableDefinitionTable,
}

impl ArtifactEnvelope {
    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(super) fn decode(
        self,
        cancel: &CancellationToken,
    ) -> Result<KbcArtifact, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let decoding = self.definitions.decode().map_err(definition_error)?;
        self.records.decode(&decoding, cancel)
    }
}

pub(super) fn encoding(
    record: &impl DefinitionReferences,
    cancel: &CancellationToken,
) -> Result<DefinitionEncoding, DefinitionReferenceError> {
    check_cancel(cancel)?;
    let mut references = HashSet::new();
    record.visit_definition_ids(
        &mut |id| {
            references.insert(id.clone());
            if references.len() > MAX_PORTABLE_IDENTITY_RECORDS {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            Ok(())
        },
        cancel,
    )?;
    PortableDefinitionTable::encode(&references).map_err(definition_error)
}

pub(super) fn encode_artifact(
    artifact: &KbcArtifact,
    cancel: &CancellationToken,
) -> Result<ArtifactEnvelope, DefinitionReferenceError> {
    let encoding = encoding(artifact, cancel)?;
    let records = KbcArtifactRecord::encode(artifact, &encoding, cancel)?;
    Ok(ArtifactEnvelope {
        records,
        definitions: encoding.table,
    })
}

pub(super) fn encode_program(
    program: &BytecodeProgram,
    cancel: &CancellationToken,
) -> Result<(BytecodeProgramRecord, PortableDefinitionTable), DefinitionReferenceError> {
    let encoding = encoding(program, cancel)?;
    let records = BytecodeProgramRecord::encode(program, &encoding, cancel)?;
    Ok((records, encoding.table))
}

pub(super) fn encode_module(
    module: &BytecodeModule,
    cancel: &CancellationToken,
) -> Result<(BytecodeModuleRecord, PortableDefinitionTable), DefinitionReferenceError> {
    let encoding = encoding(module, cancel)?;
    let records = BytecodeModuleRecord::encode(module, &encoding, cancel)?;
    Ok((records, encoding.table))
}

pub(crate) fn definition_error(error: PortableDefinitionError) -> DefinitionReferenceError {
    match error {
        PortableDefinitionError::RecordLimit | PortableDefinitionError::InvalidIdentity(_) => {
            DefinitionReferenceError::LimitExceeded
        }
        PortableDefinitionError::InvalidRecord | PortableDefinitionError::InvalidReference => {
            DefinitionReferenceError::InvalidContract
        }
    }
}

mod slots;
