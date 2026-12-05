//! File-local table keys; generated placements never encode impl declarations.
use crate::exec_types::{bridges::InterfaceTableKey, identity::wire_error};
use crate::{declarations::wire::leaf::NominalTyRecord, type_wire::WireType};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::ty::binder::TupleProtocol;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Serialize, Deserialize)]
pub enum InterfaceTableKeyRecord {
    Authored(PortableDefinitionRef),
    Intrinsic {
        module: PortableDefinitionRef,
        receiver: WireType,
        interface: NominalTyRecord,
    },
    SharedTuple {
        module: PortableDefinitionRef,
        protocol: TupleProtocol,
        arity: NonZeroU32,
    },
}

impl InterfaceTableKeyRecord {
    pub fn encode(
        key: &InterfaceTableKey,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let reference = |id: &DefinitionId| encoding.reference(id).map_err(wire_error);
        let module = || {
            reference(
                &DefinitionId::root(key.module().clone())
                    .map_err(|_| DefinitionReferenceError::InvalidContract)?,
            )
        };
        Ok(match key {
            InterfaceTableKey::Authored(id) => Self::Authored(reference(id)?),
            InterfaceTableKey::Intrinsic(key) => Self::Intrinsic {
                module: module()?,
                receiver: WireType::encode(&key.receiver, encoding, cancel)?,
                interface: NominalTyRecord::encode(&key.interface, encoding, cancel)?,
            },
            InterfaceTableKey::SharedTuple {
                protocol, arity, ..
            } => Self::SharedTuple {
                module: module()?,
                protocol: *protocol,
                arity: *arity,
            },
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceTableKey, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let resolve = |reference| decoding.resolve(reference).map_err(wire_error);
        let module = |reference| {
            let root = resolve(reference)?;
            root.is_root()
                .then(|| root.module().clone())
                .ok_or(DefinitionReferenceError::InvalidContract)
        };
        Ok(match self {
            Self::Authored(id) => InterfaceTableKey::Authored(resolve(id)?),
            Self::Intrinsic {
                module: owner,
                receiver,
                interface,
            } => InterfaceTableKey::intrinsic(
                module(owner)?,
                receiver.decode(decoding, cancel)?,
                interface.decode(decoding, cancel)?,
            ),
            Self::SharedTuple {
                module: owner,
                protocol,
                arity,
            } => InterfaceTableKey::SharedTuple {
                module: module(owner)?,
                protocol,
                arity,
            },
        })
    }
}
