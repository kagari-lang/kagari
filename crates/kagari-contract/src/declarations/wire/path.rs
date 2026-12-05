//! Bounded file-local records for common typed manual path declarations.
use crate::{
    declarations::{
        host::PathAccess,
        path::{
            HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration,
            HostVirtualSegmentDeclaration, NativePathOperation, NativePathOperationKind,
        },
    },
    decode_limits,
    type_wire::{WireType, identity::wire_error},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct NativePathOperationRecord {
    kind: NativePathOperationKind,
    path: PathDeclarationRecord,
}

impl NativePathOperationRecord {
    pub fn encode(
        value: &NativePathOperation,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            kind: value.kind,
            path: PathDeclarationRecord::encode(&value.path, encoding, cancel)?,
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<NativePathOperation, DefinitionReferenceError> {
        Ok(NativePathOperation {
            kind: self.kind,
            path: self.path.decode(decoding, cancel)?,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct PathDeclarationRecord {
    root: PortableDefinitionRef,
    #[serde(deserialize_with = "decode_limits::nested")]
    segments: Vec<WireHostPathSegmentDeclaration>,
    access: PathAccess,
    schema_epoch: u64,
}

impl PathDeclarationRecord {
    /// Encode bounded shared path facts with canonical file-local identities.
    pub fn encode(
        value: &HostPathDeclaration,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(PathDeclarationRecord {
            root: encoding.reference(&value.root).map_err(wire_error)?,
            segments: value
                .segments
                .iter()
                .map(|value| WireHostPathSegmentDeclaration::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            access: value.access,
            schema_epoch: value.schema_epoch,
        })
    }
}

impl PathDeclarationRecord {
    /// Decode identities and bounded semantic types without granting execution.
    /// The receiving declaration or executable validator checks schema/access.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<HostPathDeclaration, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(HostPathDeclaration {
            root: decoding.resolve(self.root).map_err(wire_error)?,
            segments: self
                .segments
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            access: self.access,
            schema_epoch: self.schema_epoch,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct WireHostIndexSegmentDeclaration {
    slot: u32,
    collection: WireType,
    index: WireType,
    result: WireType,
    access: PathAccess,
}

impl WireHostIndexSegmentDeclaration {
    fn encode(
        value: &HostIndexSegmentDeclaration,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(WireHostIndexSegmentDeclaration {
            slot: value.slot,
            collection: WireType::encode(&value.collection, encoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            index: WireType::encode(&value.index, encoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            result: WireType::encode(&value.result, encoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            access: value.access,
        })
    }
}

impl WireHostIndexSegmentDeclaration {
    pub(super) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<HostIndexSegmentDeclaration, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(HostIndexSegmentDeclaration {
            slot: self.slot,
            collection: self
                .collection
                .decode(decoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            index: self
                .index
                .decode(decoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            result: self
                .result
                .decode(decoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            access: self.access,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct WireHostVirtualSegmentDeclaration {
    name: String,
    result: WireType,
    access: PathAccess,
}

impl WireHostVirtualSegmentDeclaration {
    fn encode(
        value: &HostVirtualSegmentDeclaration,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(WireHostVirtualSegmentDeclaration {
            name: value.name.clone(),
            result: WireType::encode(&value.result, encoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            access: value.access,
        })
    }
}

impl WireHostVirtualSegmentDeclaration {
    pub(super) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<HostVirtualSegmentDeclaration, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(HostVirtualSegmentDeclaration {
            name: self.name,
            result: self
                .result
                .decode(decoding, cancel)
                .map_err(DefinitionReferenceError::from)?,
            access: self.access,
        })
    }
}

#[derive(Serialize, Deserialize)]
enum WireHostPathSegmentDeclaration {
    Field(PortableDefinitionRef),
    Index(WireHostIndexSegmentDeclaration),
    Virtual(WireHostVirtualSegmentDeclaration),
}

impl WireHostPathSegmentDeclaration {
    fn encode(
        value: &HostPathSegmentDeclaration,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            HostPathSegmentDeclaration::Field(id) => {
                WireHostPathSegmentDeclaration::Field(encoding.reference(id).map_err(wire_error)?)
            }
            HostPathSegmentDeclaration::Index(segment) => WireHostPathSegmentDeclaration::Index(
                WireHostIndexSegmentDeclaration::encode(segment, encoding, cancel)?,
            ),
            HostPathSegmentDeclaration::Virtual(segment) => {
                WireHostPathSegmentDeclaration::Virtual(WireHostVirtualSegmentDeclaration::encode(
                    segment, encoding, cancel,
                )?)
            }
        })
    }
}

impl WireHostPathSegmentDeclaration {
    fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<HostPathSegmentDeclaration, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match self {
            Self::Field(id) => {
                HostPathSegmentDeclaration::Field(decoding.resolve(id).map_err(wire_error)?)
            }
            Self::Index(segment) => {
                HostPathSegmentDeclaration::Index(segment.decode(decoding, cancel)?)
            }
            Self::Virtual(segment) => {
                HostPathSegmentDeclaration::Virtual(segment.decode(decoding, cancel)?)
            }
        })
    }
}
