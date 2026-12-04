//! MIR file records; semantic and verification ownership remain in the MIR owners.
mod calls;
mod function;
pub(crate) mod instruction;

#[cfg(test)]
mod tests;

use crate::program::updates::reference_error;
use crate::{
    codec::wire::function::MirModuleRecord,
    program::{VerifiedMirProgram, records::MirProgram},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{PortableDefinitionError, PortableDefinitionTable},
    },
};
use kagari_contract::{
    decode_limits,
    exports::wire::ProgramExportsRecord,
    updates::{
        limits::{Budget, Limits},
        wire::UpdateEvidenceRecord,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Flattening records and the table preserves the envelope's serialized field order.
/// No semantic model is instantiated with file-local references.
#[derive(Serialize, Deserialize)]
pub(crate) struct ProgramRecord {
    root: ModuleIdentity,
    #[serde(deserialize_with = "decode_limits::modules")]
    modules: Vec<MirModuleRecord>,
    definitions: PortableDefinitionTable,
    exports: ProgramExportsRecord,
    update_evidence: UpdateEvidenceRecord,
}

impl ProgramRecord {
    pub(crate) fn encode(
        program: &VerifiedMirProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut references = HashSet::new();
        for module in program.modules() {
            module.visit_definition_ids(
                &mut |id| {
                    references.insert(id.clone());
                    Ok(())
                },
                cancel,
            )?;
        }
        program.exports().visit_definition_ids(
            &mut |id| {
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
        program.update_evidence().visit_definition_ids(
            &mut |id| {
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
        let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
        let modules = program
            .modules()
            .iter()
            .map(|module| MirModuleRecord::encode(module, &encoding, cancel))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            root: program.root().clone(),
            modules,
            exports: ProgramExportsRecord::encode(program.exports(), &encoding, cancel)?,
            update_evidence: UpdateEvidenceRecord::encode(
                program.update_evidence(),
                &encoding,
                &mut Budget::new(Limits::default(), cancel).map_err(reference_error)?,
            )
            .map_err(reference_error)?,
            definitions: encoding.table,
        })
    }

    pub(crate) fn decode(
        self,
        cancel: &CancellationToken,
    ) -> Result<MirProgram, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let decoding = self.definitions.decode().map_err(wire_error)?;
        let modules = self
            .modules
            .into_iter()
            .map(|module| module.decode(&decoding, cancel))
            .collect::<Result<_, _>>()?;
        let exports = self.exports.decode(&decoding, cancel)?;
        let update_evidence = self
            .update_evidence
            .decode(
                &decoding,
                &mut Budget::new(Limits::default(), cancel).map_err(reference_error)?,
            )
            .map_err(reference_error)?;
        check_cancel(cancel)?;
        Ok(MirProgram {
            root: self.root,
            modules,
            exports,
            update_evidence,
        })
    }
}

pub(crate) fn wire_error(error: PortableDefinitionError) -> DefinitionReferenceError {
    match error {
        PortableDefinitionError::RecordLimit | PortableDefinitionError::InvalidIdentity(_) => {
            DefinitionReferenceError::LimitExceeded
        }
        PortableDefinitionError::InvalidRecord | PortableDefinitionError::InvalidReference => {
            DefinitionReferenceError::InvalidContract
        }
    }
}
