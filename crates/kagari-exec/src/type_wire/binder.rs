//! Portable binder records; every identity is a reference into one file table.
use crate::type_wire::identity::IdentityTransformError;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::check_cancel,
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::ty::binder::BinderOwner;
use serde::{Deserialize, Serialize};

/// File-local reference to an authored binder owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BinderOwnerRecord(PortableDefinitionRef);

impl BinderOwnerRecord {
    /// Encode a bounded owner using the file's canonical definition table.
    pub fn encode(
        owner: &BinderOwner,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, IdentityTransformError> {
        check_cancel(cancel)?;
        owner.validate()?;
        let BinderOwner::Authored(id) = owner;
        Ok(Self(encoding.reference(id)?))
    }

    /// Resolve and validate the owner shape without granting declaration membership.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<BinderOwner, IdentityTransformError> {
        check_cancel(cancel)?;
        let owner = BinderOwner::Authored(decoding.resolve(self.0)?);
        owner.validate()?;
        Ok(owner)
    }
}
