//! File-local shared/interface calls and their generic operation witnesses.
use crate::{
    call_contracts::{
        construction::evidence::ConstructionWitness,
        generic::GenericBody,
        interface::{InterfaceCallContract, TypeNormalization},
        shared::SharedCall,
        witness::{OperationWitness, SharedMethodWitness},
    },
    exec_types::wire::module::{ConcreteFunctionIdentityRecord, InterfaceTableApplicationRecord},
};
use crate::{
    declarations::{
        reference::ReferenceAccess,
        wire::{
            leaf::{CallableImplementationRecord, NominalTyRecord},
            native::{NativeCallableRequirementRecord, SignatureRecord},
            signature::{GenericBoundRecord, GenericParamRecord},
        },
    },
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

/// File-local GenericBody facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct GenericBodyRecord {
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    parameters: Vec<GenericParamRecord>,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    bounds: Vec<GenericBoundRecord>,
}

impl GenericBodyRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &GenericBody,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            parameters: value
                .parameters
                .iter()
                .map(|value| GenericParamRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            bounds: value
                .bounds
                .iter()
                .map(|value| GenericBoundRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<GenericBody, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(GenericBody {
            parameters: self
                .parameters
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            bounds: self
                .bounds
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// File-local SharedMethodWitness facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(crate) struct SharedMethodWitnessRecord {
    requirement: NativeCallableRequirementRecord,
    implementation: InterfaceTableApplicationRecord,
}

impl SharedMethodWitnessRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn encode(
        value: &SharedMethodWitness,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            requirement: NativeCallableRequirementRecord::encode(
                &value.requirement,
                encoding,
                cancel,
            )?,
            implementation: InterfaceTableApplicationRecord::encode(
                &value.implementation,
                encoding,
                cancel,
            )?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn decode(
        self,
        operations: Vec<OperationWitness>,
        constructions: Vec<ConstructionWitness>,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<SharedMethodWitness, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(SharedMethodWitness {
            constructions,
            operations,
            requirement: self.requirement.decode(decoding, cancel)?,
            implementation: self.implementation.decode(decoding, cancel)?,
        })
    }
}

pub mod evidence;
use evidence::EvidenceRecord;

/// File-local SharedCall facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct SharedCallRecord {
    entry: SharedCallEntryRecord,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    operations: Vec<EvidenceRecord>,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    constructions: Vec<EvidenceRecord>,
}

#[derive(Serialize, Deserialize)]
struct SharedCallEntryRecord {
    receiver_access: Option<ReferenceAccess>,
    instance: ConcreteFunctionIdentityRecord,
    implementation: CallableImplementationRecord,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    arguments: Vec<WireType>,
    signature: SignatureRecord,
}

impl SharedCallRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &SharedCall,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            entry: SharedCallEntryRecord::encode(value, encoding, cancel)?,
            constructions: value
                .constructions
                .iter()
                .map(|value| EvidenceRecord::encode_construction(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            operations: value
                .operations
                .iter()
                .map(|value| EvidenceRecord::encode_operation(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<SharedCall, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let operations = self
            .operations
            .into_iter()
            .map(|value| value.decode_operation(decoding, cancel))
            .collect::<Result<_, _>>()?;
        let constructions = self
            .constructions
            .into_iter()
            .map(|value| value.decode_construction(decoding, cancel))
            .collect::<Result<_, _>>()?;
        self.entry
            .decode(operations, constructions, decoding, cancel)
    }
}

impl SharedCallEntryRecord {
    fn encode(
        value: &SharedCall,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            instance: ConcreteFunctionIdentityRecord::encode(&value.instance, encoding, cancel)?,
            receiver_access: value.receiver_access,
            implementation: CallableImplementationRecord::encode(
                &value.implementation,
                encoding,
                cancel,
            )?,
            arguments: value
                .arguments
                .iter()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .collect::<Result<_, _>>()?,
            signature: SignatureRecord::encode(&value.signature, encoding, cancel)?,
        })
    }

    fn decode(
        self,
        operations: Vec<OperationWitness>,
        constructions: Vec<ConstructionWitness>,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<SharedCall, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(SharedCall {
            constructions,
            receiver_access: self.receiver_access,
            instance: self.instance.decode(decoding, cancel)?,
            implementation: self.implementation.decode(decoding, cancel)?,
            arguments: self
                .arguments
                .into_iter()
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .collect::<Result<_, _>>()?,
            signature: self.signature.decode(decoding, cancel)?,
            operations,
        })
    }
}

/// File-local InterfaceCallContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct InterfaceCallContractRecord {
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    normalizations: Vec<TypeNormalizationRecord>,
    receiver: Option<WireType>,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    operations: Vec<EvidenceRecord>,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    constructions: Vec<EvidenceRecord>,
    interface: NominalTyRecord,
    method_slot: u32,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    arguments: Vec<WireType>,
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
        Ok(Self {
            normalizations: value
                .normalizations
                .iter()
                .map(|value| TypeNormalizationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            receiver: value
                .receiver
                .as_ref()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .transpose()?,
            constructions: value
                .constructions
                .iter()
                .map(|value| EvidenceRecord::encode_construction(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            operations: value
                .operations
                .iter()
                .map(|value| EvidenceRecord::encode_operation(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            interface: NominalTyRecord::encode(&value.interface, encoding, cancel)?,
            method_slot: value.method_slot,
            arguments: value
                .arguments
                .iter()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .collect::<Result<_, _>>()?,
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
            receiver: self
                .receiver
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .transpose()?,
            operations: self
                .operations
                .into_iter()
                .map(|value| value.decode_operation(decoding, cancel))
                .collect::<Result<_, _>>()?,
            interface: self.interface.decode(decoding, cancel)?,
            method_slot: self.method_slot,
            arguments: self
                .arguments
                .into_iter()
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .collect::<Result<_, _>>()?,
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
