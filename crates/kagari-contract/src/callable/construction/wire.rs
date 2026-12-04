//! File-local construction requirements; witness trees belong to callable wire evidence.
use crate::callable::construction::evidence::ConstructionRequirement;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use kagari_types::{declaration::wire::leaf::NominalTyRecord, ty::wire::WireType};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct ConstructionRequirementRecord {
    receiver: WireType,
    interface: NominalTyRecord,
}

impl ConstructionRequirementRecord {
    pub fn encode(
        value: &ConstructionRequirement,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            receiver: WireType::encode(&value.receiver, encoding, cancel)?,
            interface: NominalTyRecord::encode(&value.interface, encoding, cancel)?,
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ConstructionRequirement, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(ConstructionRequirement {
            receiver: self.receiver.decode(decoding, cancel)?,
            interface: self.interface.decode(decoding, cancel)?,
        })
    }
}
