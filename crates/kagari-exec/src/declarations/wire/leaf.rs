//! Nominal wire applications and callable implementation selectors.
use crate::{
    declarations::callable::CallableImplementation,
    decode_limits,
    type_wire::{WireType, identity::wire_error},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::{language::conversion::ConversionAdapter, ty::NominalTy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub struct NominalTyRecord {
    declaration: PortableDefinitionRef,
    #[serde(
        deserialize_with = "decode_limits::nested",
        serialize_with = "decode_limits::write_nested"
    )]
    arguments: Vec<WireType>,
    #[serde(
        deserialize_with = "decode_limits::associated_type_map",
        serialize_with = "decode_limits::write_associated_type_map"
    )]
    associated_types: BTreeMap<PortableDefinitionRef, WireType>,
}

impl NominalTyRecord {
    pub fn encode(
        value: &NominalTy,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut associated_types = BTreeMap::new();
        for (member, ty) in &value.associated_types {
            let member = encoding.reference(member).map_err(wire_error)?;
            let ty = WireType::encode(ty, encoding, cancel)?;
            if associated_types.insert(member, ty).is_some() {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
        Ok(Self {
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            arguments: value
                .arguments
                .iter()
                .map(|ty| WireType::encode(ty, encoding, cancel))
                .collect::<Result<_, _>>()?,
            associated_types,
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<NominalTy, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut associated_types = BTreeMap::new();
        for (member, ty) in self.associated_types {
            let member = decoding.resolve(member).map_err(wire_error)?;
            let ty = ty.decode(decoding, cancel)?;
            if associated_types.insert(member, ty).is_some() {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
        Ok(NominalTy {
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            arguments: self
                .arguments
                .into_iter()
                .map(|ty| ty.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            associated_types,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct CallableImplementationRecord(CallableImplementationKind);

#[derive(Serialize, Deserialize)]
enum CallableImplementationKind {
    Required,
    Script,
    Native(PortableDefinitionRef),
}

impl CallableImplementationRecord {
    pub fn encode(
        value: &CallableImplementation,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self(match value {
            CallableImplementation::Required => CallableImplementationKind::Required,
            CallableImplementation::Script => CallableImplementationKind::Script,
            CallableImplementation::Native(id) => {
                CallableImplementationKind::Native(encoding.reference(id).map_err(wire_error)?)
            }
        }))
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<CallableImplementation, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match self.0 {
            CallableImplementationKind::Required => CallableImplementation::Required,
            CallableImplementationKind::Script => CallableImplementation::Script,
            CallableImplementationKind::Native(id) => {
                CallableImplementation::Native(decoding.resolve(id).map_err(wire_error)?)
            }
        })
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct ConversionAdapterRecord {
    method: PortableDefinitionRef,
    error: PortableDefinitionRef,
    result: PortableDefinitionRef,
}

impl ConversionAdapterRecord {
    pub(super) fn encode(
        value: &ConversionAdapter,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            method: encoding.reference(&value.method).map_err(wire_error)?,
            error: encoding.reference(&value.error).map_err(wire_error)?,
            result: encoding.reference(&value.result).map_err(wire_error)?,
        })
    }

    pub(super) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ConversionAdapter, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(ConversionAdapter {
            method: decoding.resolve(self.method).map_err(wire_error)?,
            error: decoding.resolve(self.error).map_err(wire_error)?,
            result: decoding.resolve(self.result).map_err(wire_error)?,
        })
    }
}
