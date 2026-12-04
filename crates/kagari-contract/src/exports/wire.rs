//! Bounded export records with explicit portable definition references.

use crate::exports::{ExportNamespace, MAX_EXPORT_RECORDS, ProgramExports, TypeExport};
use crate::types::identity::wire_error;
use kagari_common::{
    cancellation::CancellationToken,
    decode_limits::bounded_vec,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::ty::wire::WireType;
use serde::{Deserialize, Deserializer, Serialize};

#[cfg(test)]
mod tests;

/// File-local facts only; decoding does not grant executable or public authority.
#[derive(Serialize, Deserialize)]
pub struct ProgramExportsRecord {
    #[serde(deserialize_with = "records")]
    namespaces: Vec<NamespaceRecord>,
    entry: Option<PortableDefinitionRef>,
}

#[derive(Serialize, Deserialize)]
struct NamespaceRecord {
    identity: ModuleIdentity,
    #[serde(deserialize_with = "records")]
    modules: Vec<(String, ModuleIdentity)>,
    #[serde(deserialize_with = "records")]
    functions: Vec<(String, PortableDefinitionRef)>,
    #[serde(deserialize_with = "records")]
    types: Vec<(String, TypeExportRecord)>,
}

#[derive(Serialize, Deserialize)]
enum TypeExportRecord {
    Declaration(PortableDefinitionRef),
    Closed(WireType),
    OpenAlias { arity: u32 },
}

impl TypeExportRecord {
    fn encode(
        value: &TypeExport,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            TypeExport::Declaration(id) => {
                Self::Declaration(encoding.reference(id).map_err(wire_error)?)
            }
            TypeExport::Closed(ty) => Self::Closed(WireType::encode(ty, encoding, cancel)?),
            TypeExport::OpenAlias { arity } => Self::OpenAlias { arity: *arity },
        })
    }

    fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<TypeExport, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match self {
            Self::Declaration(id) => {
                TypeExport::Declaration(decoding.resolve(id).map_err(wire_error)?)
            }
            Self::Closed(ty) => TypeExport::Closed(ty.decode(decoding, cancel)?),
            Self::OpenAlias { arity } => TypeExport::OpenAlias { arity },
        })
    }
}

fn records<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    bounded_vec(deserializer, MAX_EXPORT_RECORDS, "export record")
}

impl ProgramExportsRecord {
    /// Encode a bounded graph using the enclosing artifact's definition table.
    pub fn encode(
        value: &ProgramExports,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        value.check_shape(cancel)?;
        Ok(Self {
            namespaces: value
                .namespaces
                .iter()
                .map(|(identity, namespace)| {
                    check_cancel(cancel)?;
                    Ok(NamespaceRecord {
                        identity: identity.clone(),
                        modules: namespace
                            .modules
                            .iter()
                            .map(|(name, identity)| (name.clone(), identity.clone()))
                            .collect(),
                        functions: namespace
                            .functions
                            .iter()
                            .map(|(name, id)| {
                                check_cancel(cancel)?;
                                Ok((name.clone(), encoding.reference(id).map_err(wire_error)?))
                            })
                            .collect::<Result<_, DefinitionReferenceError>>()?,
                        types: namespace
                            .types
                            .iter()
                            .map(|(name, export)| {
                                Ok((
                                    name.clone(),
                                    TypeExportRecord::encode(export, encoding, cancel)?,
                                ))
                            })
                            .collect::<Result<_, DefinitionReferenceError>>()?,
                    })
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            entry: value
                .entry
                .as_ref()
                .map(|id| encoding.reference(id).map_err(wire_error))
                .transpose()?,
        })
    }

    /// Resolve references without silently overwriting duplicate namespace/name records.
    /// The Program verifier must subsequently check reachability and callable/type authority.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ProgramExports, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut result = ProgramExports {
            entry: self
                .entry
                .map(|id| decoding.resolve(id).map_err(wire_error))
                .transpose()?,
            ..Default::default()
        };
        let mut count = self.namespaces.len() + usize::from(result.entry.is_some());
        for record in self.namespaces {
            check_cancel(cancel)?;
            count = count
                .checked_add(record.modules.len())
                .and_then(|count| count.checked_add(record.functions.len()))
                .and_then(|count| count.checked_add(record.types.len()))
                .filter(|count| *count <= MAX_EXPORT_RECORDS)
                .ok_or(DefinitionReferenceError::LimitExceeded)?;
            let mut namespace = ExportNamespace::default();
            for (name, identity) in record.modules {
                check_cancel(cancel)?;
                if namespace.modules.insert(name, identity).is_some() {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
            }
            for (name, id) in record.functions {
                check_cancel(cancel)?;
                if namespace
                    .functions
                    .insert(name, decoding.resolve(id).map_err(wire_error)?)
                    .is_some()
                {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
            }
            for (name, export) in record.types {
                check_cancel(cancel)?;
                if namespace
                    .types
                    .insert(name, export.decode(decoding, cancel)?)
                    .is_some()
                {
                    return Err(DefinitionReferenceError::InvalidContract);
                }
            }
            if result
                .namespaces
                .insert(record.identity, namespace)
                .is_some()
            {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
        result.check_shape(cancel)?;
        Ok(result)
    }
}
