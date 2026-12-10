//! Native declaration, callable requirement and signature wire records.
use crate::{
    declarations::{
        NativeDeclaration,
        wire::{leaf::NominalTyRecord, signature::FnDeclRecord},
    },
    type_wire::{WireType, identity::wire_error},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::{callable::Signature, language::operation::NativeCallableRequirement};
use serde::{Deserialize, Deserializer, Serialize, de::Error};

// The legacy record started with an Option tag (0 or 1). Fail closed before
// bincode can reinterpret that record's remaining fields in the new layout.
const NATIVE_DECLARATION_TAG: u8 = b'N';

fn deserialize_native_declaration_tag<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<u8, D::Error> {
    let tag = u8::deserialize(deserializer)?;
    if tag != NATIVE_DECLARATION_TAG {
        return Err(Error::custom("unsupported native declaration wire layout"));
    }
    Ok(tag)
}

/// File-local NativeDeclaration facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct NativeDeclarationRecord {
    #[serde(deserialize_with = "deserialize_native_declaration_tag")]
    tag: u8,
    concrete_result: Option<WireType>,
    declaration: PortableDefinitionRef,
    function: FnDeclRecord,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    callable_requirements: Vec<NativeCallableRequirementRecord>,
}

impl NativeDeclarationRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub fn encode(
        value: &NativeDeclaration,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            tag: NATIVE_DECLARATION_TAG,
            concrete_result: value
                .concrete_result
                .as_ref()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .transpose()?,
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            function: FnDeclRecord::encode(&value.function, encoding, cancel)?,
            callable_requirements: value
                .callable_requirements
                .iter()
                .map(|value| NativeCallableRequirementRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<NativeDeclaration, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(NativeDeclaration {
            concrete_result: self
                .concrete_result
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .transpose()?,
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            function: self.function.decode(decoding, cancel)?,
            callable_requirements: self
                .callable_requirements
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// File-local NativeCallableRequirement facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct NativeCallableRequirementRecord {
    receiver: WireType,
    interface: NominalTyRecord,
    member: PortableDefinitionRef,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    arguments: Vec<WireType>,
}

impl NativeCallableRequirementRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub fn encode(
        value: &NativeCallableRequirement,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            receiver: WireType::encode(&value.receiver, encoding, cancel)?,
            interface: NominalTyRecord::encode(&value.interface, encoding, cancel)?,
            member: encoding.reference(&value.member).map_err(wire_error)?,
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
    /// The caller retains the resulting scope and performs semantic verification.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<NativeCallableRequirement, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(NativeCallableRequirement {
            receiver: self.receiver.decode(decoding, cancel)?,
            interface: self.interface.decode(decoding, cancel)?,
            member: decoding.resolve(self.member).map_err(wire_error)?,
            arguments: self
                .arguments
                .into_iter()
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// File-local Signature facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct SignatureRecord {
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    params: Vec<WireType>,
    result: WireType,
}

impl SignatureRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub fn encode(
        value: &Signature,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            params: value
                .params
                .iter()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .collect::<Result<_, _>>()?,
            result: WireType::encode(&value.result, encoding, cancel)?,
        })
    }

    pub(crate) fn type_node_count(&self) -> usize {
        self.params
            .iter()
            .chain([&self.result])
            .map(WireType::node_count)
            .sum()
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<Signature, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Signature {
            params: self
                .params
                .into_iter()
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .collect::<Result<_, _>>()?,
            result: self.result.decode(decoding, cancel)?,
        })
    }
}
