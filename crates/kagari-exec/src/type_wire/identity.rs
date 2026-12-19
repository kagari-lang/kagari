//! Standalone portable type encoding and identity conversion errors.
use crate::type_wire::WireType;
use kagari_base::{
    cancellation::CancellationToken,
    decode_limits::bounded_vec,
    identity::{
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{PortableDefinitionError, PortableDefinitionTable},
    },
};
use kagari_types::ty::{Ty, substitution::TypeTransformError};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::HashSet, error::Error, fmt};

#[derive(Debug)]
pub enum IdentityTransformError {
    Identity(PortableDefinitionError),
    Type(TypeTransformError),
}

impl fmt::Display for IdentityTransformError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Identity(error) => error.fmt(formatter),
            Self::Type(error) => write!(formatter, "invalid ABI identity conversion: {error:?}"),
        }
    }
}

impl Error for IdentityTransformError {}

impl From<PortableDefinitionError> for IdentityTransformError {
    fn from(error: PortableDefinitionError) -> Self {
        Self::Identity(error)
    }
}

impl From<TypeTransformError> for IdentityTransformError {
    fn from(error: TypeTransformError) -> Self {
        Self::Type(error)
    }
}

pub(crate) fn wire_error(error: PortableDefinitionError) -> DefinitionReferenceError {
    match error {
        PortableDefinitionError::RecordLimit => DefinitionReferenceError::LimitExceeded,
        PortableDefinitionError::Cancelled => DefinitionReferenceError::Cancelled,
        _ => DefinitionReferenceError::InvalidContract,
    }
}

impl From<IdentityTransformError> for DefinitionReferenceError {
    fn from(error: IdentityTransformError) -> Self {
        match error {
            IdentityTransformError::Identity(error) => wire_error(error),
            IdentityTransformError::Type(error) => error.into(),
        }
    }
}

impl From<DefinitionReferenceError> for IdentityTransformError {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => TypeTransformError::Cancelled.into(),
            DefinitionReferenceError::LimitExceeded => TypeTransformError::LimitExceeded.into(),
            DefinitionReferenceError::InvalidContract => TypeTransformError::InvalidContract.into(),
        }
    }
}

/// A portable type set owns flat file records and their exact identity table.
/// Serde reads bounded unverified nodes; decode checks their shapes and references
/// while resolving file references to context-free definition identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableTypes {
    definitions: PortableDefinitionTable,
    #[serde(deserialize_with = "decode_types")]
    types: Vec<WireType>,
}

fn decode_types<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<WireType>, D::Error> {
    bounded_vec(input, usize::MAX, "portable type")
}

impl PortableTypes {
    pub fn encode(
        types: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<Self, IdentityTransformError> {
        check_cancel(cancel)?;
        let mut references = HashSet::new();
        for ty in types {
            ty.visit_definition_ids(
                &mut |id| {
                    references.insert(id.clone());
                    Ok(())
                },
                cancel,
            )?;
        }
        let encoding = PortableDefinitionTable::encode(&references)?;
        let types = types
            .iter()
            .map(|ty| WireType::encode(ty, &encoding, cancel))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            definitions: encoding.table,
            types,
        })
    }

    pub fn decode(self, cancel: &CancellationToken) -> Result<Vec<Ty>, IdentityTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let decoding = self.definitions.decode(cancel)?;
        self.types
            .into_iter()
            .map(|ty| ty.decode(&decoding, cancel))
            .collect()
    }
}

#[cfg(test)]
mod tests;
