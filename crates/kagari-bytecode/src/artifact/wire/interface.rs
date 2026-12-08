//! File-local interface tables and parent mappings.
use crate::artifact::wire::definition_error;
use crate::module::{
    CallableTarget, InterfaceMethodSlot, InterfaceParentRecord, InterfaceTableRecord,
};
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_base::identity::wire::DefinitionDecoding;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_exec::{
    declarations::wire::leaf::NominalTyRecord,
    exec_types::wire::{bridge::InterfaceTableKeyRecord, module::InterfaceTableApplicationRecord},
    type_wire::WireType,
};
use serde::{Deserialize, Serialize};

/// File-local InterfaceTableRecord facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(in crate::artifact) struct InterfaceTableRecordWire {
    #[serde(deserialize_with = "kagari_exec::decode_limits::nested")]
    arguments: Vec<WireType>,
    key: InterfaceTableKeyRecord,
    #[serde(deserialize_with = "kagari_exec::decode_limits::table")]
    methods: Vec<InterfaceMethodSlotRecord>,
    #[serde(deserialize_with = "kagari_exec::decode_limits::nested")]
    parents: Vec<InterfaceParentRecordWire>,
}

impl InterfaceTableRecordWire {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub(in crate::artifact) fn encode(
        value: &InterfaceTableRecord,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            arguments: value
                .arguments
                .iter()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .collect::<Result<_, _>>()?,
            key: InterfaceTableKeyRecord::encode(&value.key, encoding, cancel)?,
            methods: value
                .methods
                .iter()
                .map(|value| InterfaceMethodSlotRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            parents: value
                .parents
                .iter()
                .map(|value| InterfaceParentRecordWire::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(in crate::artifact) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceTableRecord, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(InterfaceTableRecord {
            arguments: self
                .arguments
                .into_iter()
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .collect::<Result<_, _>>()?,
            key: self.key.decode(decoding, cancel)?,
            methods: self
                .methods
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            parents: self
                .parents
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// File-local InterfaceParentRecord facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(in crate::artifact) struct InterfaceParentRecordWire {
    interface: NominalTyRecord,
    implementation: InterfaceTableApplicationRecord,
}

impl InterfaceParentRecordWire {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub(in crate::artifact) fn encode(
        value: &InterfaceParentRecord,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            interface: NominalTyRecord::encode(&value.interface, encoding, cancel)?,
            implementation: InterfaceTableApplicationRecord::encode(
                &value.implementation,
                encoding,
                cancel,
            )?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(in crate::artifact) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceParentRecord, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(InterfaceParentRecord {
            interface: self.interface.decode(decoding, cancel)?,
            implementation: self.implementation.decode(decoding, cancel)?,
        })
    }
}

/// File-local InterfaceMethodSlot facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(in crate::artifact) struct InterfaceMethodSlotRecord {
    method: PortableDefinitionRef,
    target: CallableTarget,
}

impl InterfaceMethodSlotRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    pub(in crate::artifact) fn encode(
        value: &InterfaceMethodSlot,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            method: encoding
                .reference(&value.method)
                .map_err(definition_error)?,
            target: value.target,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller retains the resulting scope and performs semantic verification.
    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(in crate::artifact) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceMethodSlot, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(InterfaceMethodSlot {
            method: decoding.resolve(self.method).map_err(definition_error)?,
            target: self.target,
        })
    }
}
