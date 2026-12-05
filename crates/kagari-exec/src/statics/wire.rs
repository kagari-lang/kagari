//! Portable static records use the enclosing artifact's bounded identity table.
use crate::exec_types::identity::wire_error;
use crate::statics::{StaticContract, StaticDescriptor};
use crate::type_wire::WireType;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::DefinitionReferenceError,
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::visibility::Visibility;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct StaticContractRecord {
    declaration: PortableDefinitionRef,
    supplier: ModuleIdentity,
    name: String,
    ty: WireType,
    mutable: bool,
    visibility: Visibility,
}

impl StaticContractRecord {
    pub fn encode(
        value: &StaticContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            supplier: value.supplier.clone(),
            name: value.name.clone(),
            ty: WireType::encode(&value.ty, encoding, cancel)?,
            mutable: value.mutable,
            visibility: value.visibility,
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<StaticContract, DefinitionReferenceError> {
        Ok(StaticContract {
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            supplier: self.supplier,
            name: self.name,
            ty: self.ty.decode(decoding, cancel)?,
            mutable: self.mutable,
            visibility: self.visibility,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct StaticDescriptorRecord<I> {
    contract: StaticContractRecord,
    initializer: I,
}

impl<I: Clone> StaticDescriptorRecord<I> {
    pub fn encode(
        value: &StaticDescriptor<I>,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            contract: StaticContractRecord::encode(&value.contract, encoding, cancel)?,
            initializer: value.initializer.clone(),
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<StaticDescriptor<I>, DefinitionReferenceError> {
        Ok(StaticDescriptor {
            contract: self.contract.decode(decoding, cancel)?,
            initializer: self.initializer,
        })
    }
}
