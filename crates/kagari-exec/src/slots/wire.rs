//! File-local semantic slot types and generic callable facts.
use crate::{call_contracts::wire::GenericBodyRecord, slots::SemanticSlots};
use crate::{declarations::wire::native::NativeCallableRequirementRecord, type_wire::WireType};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use kagari_types::ty::Ty;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// File-local SemanticSlots facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct SemanticSlotsRecord {
    generic: Option<GenericBodyRecord>,
    protocol_adapter: Option<NativeCallableRequirementRecord>,
    #[serde(deserialize_with = "crate::decode_limits::slot_map")]
    params: BTreeMap<usize, WireType>,
    result: Option<WireType>,
    #[serde(deserialize_with = "crate::decode_limits::slot_map")]
    locals: BTreeMap<usize, WireType>,
    #[serde(deserialize_with = "crate::decode_limits::slot_map")]
    registers: BTreeMap<usize, WireType>,
}

impl SemanticSlotsRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &SemanticSlots,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            generic: value
                .generic
                .as_ref()
                .map(|value| GenericBodyRecord::encode(value, encoding, cancel))
                .transpose()?,
            protocol_adapter: value
                .protocol_adapter
                .as_ref()
                .map(|value| NativeCallableRequirementRecord::encode(value, encoding, cancel))
                .transpose()?,
            params: encode_slots(&value.params, encoding, cancel)?,
            result: value
                .result
                .as_ref()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .transpose()?,
            locals: encode_slots(&value.locals, encoding, cancel)?,
            registers: encode_slots(&value.registers, encoding, cancel)?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<SemanticSlots, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(SemanticSlots {
            generic: self
                .generic
                .map(|value| value.decode(decoding, cancel))
                .transpose()?,
            protocol_adapter: self
                .protocol_adapter
                .map(|value| value.decode(decoding, cancel))
                .transpose()?,
            params: decode_slots(self.params, decoding, cancel)?,
            result: self
                .result
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .transpose()?,
            locals: decode_slots(self.locals, decoding, cancel)?,
            registers: decode_slots(self.registers, decoding, cancel)?,
        })
    }
}

// Numeric slot keys do not change identity scope; bounded map decoding rejects duplicates.
fn encode_slots(
    values: &BTreeMap<usize, Ty>,
    encoding: &DefinitionEncoding,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, WireType>, DefinitionReferenceError> {
    values
        .iter()
        .map(|(&key, value)| Ok((key, WireType::encode(value, encoding, cancel)?)))
        .collect()
}

fn decode_slots(
    values: BTreeMap<usize, WireType>,
    decoding: &DefinitionDecoding,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Ty>, DefinitionReferenceError> {
    values
        .into_iter()
        .map(|(key, value)| Ok((key, value.decode(decoding, cancel)?)))
        .collect()
}
