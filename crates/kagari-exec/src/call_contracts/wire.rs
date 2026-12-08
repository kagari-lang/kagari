//! File-local concrete fixed-slot calls and construction evidence.
use crate::{
    call_contracts::interface::{InterfaceCallContract, TypeNormalization},
    declarations::wire::leaf::NominalTyRecord,
    native_import::wire::NativeCallableApplicationRecord,
    type_wire::WireType,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use serde::{Deserialize, Serialize};

pub mod evidence;
use evidence::EvidenceRecord;

/// File-local InterfaceCallContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct InterfaceCallContractRecord {
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    normalizations: Vec<TypeNormalizationRecord>,

    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    operations: Vec<NativeCallableApplicationRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    constructions: Vec<EvidenceRecord>,
    interface: NominalTyRecord,
    method_slot: u32,
}

impl InterfaceCallContractRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &InterfaceCallContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        if value.receiver.is_some() || !value.arguments.is_empty() {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        Ok(Self {
            normalizations: value
                .normalizations
                .iter()
                .map(|value| TypeNormalizationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,

            constructions: value
                .constructions
                .iter()
                .map(|value| EvidenceRecord::encode_construction(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            operations: value
                .operations
                .iter()
                .map(|value| NativeCallableApplicationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            interface: NominalTyRecord::encode(&value.interface, encoding, cancel)?,
            method_slot: value.method_slot,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceCallContract, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(InterfaceCallContract {
            constructions: self
                .constructions
                .into_iter()
                .map(|value| value.decode_construction(decoding, cancel))
                .collect::<Result<_, _>>()?,
            normalizations: self
                .normalizations
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            receiver: None,
            operations: self
                .operations
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            interface: self.interface.decode(decoding, cancel)?,
            method_slot: self.method_slot,
            arguments: vec![],
        })
    }
}

/// File-local TypeNormalization facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
struct TypeNormalizationRecord {
    source: WireType,
    result: WireType,
}

impl TypeNormalizationRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    fn encode(
        value: &TypeNormalization,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            source: WireType::encode(&value.source, encoding, cancel)?,
            result: WireType::encode(&value.result, encoding, cancel)?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<TypeNormalization, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(TypeNormalization {
            source: self.source.decode(decoding, cancel)?,
            result: self.result.decode(decoding, cancel)?,
        })
    }
}
