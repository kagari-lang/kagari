//! Reference traversal and standalone portable type encoding.
use crate::ty::{Ty, shape, substitution::TypeTransformError, wire::WireType};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{MAX_PORTABLE_IDENTITY_RECORDS, PortableDefinitionError, PortableDefinitionTable},
    },
};
use serde::{Deserialize, Serialize};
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
        _ => DefinitionReferenceError::InvalidContract,
    }
}

impl From<IdentityTransformError> for DefinitionReferenceError {
    fn from(error: IdentityTransformError) -> Self {
        match error {
            IdentityTransformError::Identity(error) => wire_error(error),
            IdentityTransformError::Type(TypeTransformError::Cancelled) => Self::Cancelled,
            IdentityTransformError::Type(TypeTransformError::LimitExceeded) => Self::LimitExceeded,
            IdentityTransformError::Type(TypeTransformError::InvalidContract) => {
                Self::InvalidContract
            }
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

impl DefinitionReferences for Ty {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        shape::validate(self, Some(cancel)).map_err(IdentityTransformError::from)?;
        let mut pending = vec![self];
        while let Some(ty) = pending.pop() {
            check_cancel(cancel)?;
            match ty {
                Self::Host(id) | Self::SelfType(id) => visit(id)?,
                Self::Parameter { owner, .. } => owner.visit_definition_ids(visit, cancel)?,
                Self::Struct(ty) | Self::NativeObject(ty) | Self::Enum(ty) | Self::Trait(ty) => {
                    visit(&ty.declaration)?;
                    for member in ty.associated_types.keys() {
                        check_cancel(cancel)?;
                        visit(member)?;
                    }
                    pending.extend(&ty.arguments);
                    pending.extend(ty.associated_types.values());
                }
                Self::Projection {
                    arguments,
                    receiver,
                    interface,
                    member,
                } => {
                    visit(member)?;
                    visit(&interface.declaration)?;
                    for member in interface.associated_types.keys() {
                        check_cancel(cancel)?;
                        visit(member)?;
                    }
                    pending.push(receiver);
                    pending.extend(arguments);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                }
                Self::Tuple(types) => pending.extend(types),
                Self::Array(ty) | Self::Range(ty, _) => pending.push(ty),

                Self::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                Self::Builtin(_) => {}
            }
        }
        Ok(())
    }
}

/// A portable type set owns flat file records and their exact identity table.
/// Serde reads bounded unverified nodes; decode checks their shapes and references
/// while resolving file references to context-free definition identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableTypes {
    definitions: PortableDefinitionTable,
    #[serde(deserialize_with = "crate::decode_limits::table")]
    types: Vec<WireType>,
}

impl PortableTypes {
    pub fn encode(
        types: &[Ty],
        cancel: &CancellationToken,
    ) -> Result<Self, IdentityTransformError> {
        check_cancel(cancel)?;
        if types.len() > MAX_PORTABLE_IDENTITY_RECORDS {
            return Err(PortableDefinitionError::RecordLimit.into());
        }
        let mut references = HashSet::new();
        for ty in types {
            ty.visit_definition_ids(
                &mut |id| {
                    references.insert(id.clone());
                    Ok(())
                },
                cancel,
            )?;
            if references.len() > MAX_PORTABLE_IDENTITY_RECORDS {
                return Err(PortableDefinitionError::RecordLimit.into());
            }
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
        let decoding = self.definitions.decode()?;
        self.types
            .into_iter()
            .map(|ty| ty.decode(&decoding, cancel))
            .collect()
    }
}

#[cfg(test)]
mod tests;
