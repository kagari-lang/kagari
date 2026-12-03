//! Canonical identity-only portable records. No process-local table ID is encoded.
use crate::{
    decode_limits::bounded_vec,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionIdError},
    },
};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::Hash,
};
use thiserror::Error;

pub const MAX_PORTABLE_IDENTITY_RECORDS: usize = 1_000_000;

fn records<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    bounded_vec(
        deserializer,
        MAX_PORTABLE_IDENTITY_RECORDS,
        "portable identity record",
    )
}

/// Index into one portable definition table, not an in-memory definition ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PortableDefinitionRef(pub(super) u32);

impl PortableDefinitionRef {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum PortableNode {
    Root(u32),
    Child {
        parent: PortableDefinitionRef,
        kind: DefinitionKind,
        name: u32,
        occurrence: u32,
    },
}

/// Portable definition names and their dictionaries, with parents before children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableDefinitionTable {
    #[serde(deserialize_with = "records")]
    pub(super) modules: Vec<ModuleIdentity>,
    #[serde(deserialize_with = "records")]
    pub(super) symbols: Vec<String>,
    #[serde(deserialize_with = "records")]
    pub(super) nodes: Vec<PortableNode>,
}

pub(super) enum ResolvedNode<'a, T> {
    Root(&'a ModuleIdentity),
    Child {
        parent: &'a T,
        kind: DefinitionKind,
        name: &'a str,
        occurrence: u32,
    },
}

#[derive(Debug, Error)]
pub enum PortableDefinitionError {
    #[error("portable identity table exceeds its record limit")]
    RecordLimit,
    #[error("invalid or duplicate portable identity record")]
    InvalidRecord,
    #[error("portable definition reference is outside the decoded table")]
    InvalidReference,
    #[error(transparent)]
    InvalidIdentity(#[from] DefinitionIdError),
}

/// Canonical wire table and its table-local references, including ancestors.
#[derive(Debug)]
pub struct ContextFreeDefinitionEncoding {
    pub table: PortableDefinitionTable,
    pub references: HashMap<DefinitionId, PortableDefinitionRef>,
}

/// Temporary wire reference lookup. Resolved IDs do not depend on this lookup.
#[derive(Debug)]
pub struct ContextFreeDefinitionDecoding {
    references: Vec<DefinitionId>,
}

impl ContextFreeDefinitionDecoding {
    /// Resolve a reference from this wire table, or reject an out-of-range index.
    /// The returned name does not establish declaration membership or authority.
    pub fn resolve(
        &self,
        reference: PortableDefinitionRef,
    ) -> Result<DefinitionId, PortableDefinitionError> {
        self.references
            .get(reference.index())
            .cloned()
            .ok_or(PortableDefinitionError::InvalidReference)
    }
}

impl PortableDefinitionTable {
    /// Encode exact IDs and all definition ancestors.
    /// Equal names share one reference regardless of how they were constructed.
    pub fn encode_context_free(
        ids: impl IntoIterator<Item = DefinitionId>,
    ) -> Result<ContextFreeDefinitionEncoding, PortableDefinitionError> {
        let mut required = HashSet::new();
        for id in ids {
            let mut current = Some(&id);
            while let Some(id) = current {
                if !required.insert(id.clone()) {
                    break;
                }
                if required.len() > MAX_PORTABLE_IDENTITY_RECORDS {
                    return Err(PortableDefinitionError::RecordLimit);
                }
                current = id.parent();
            }
        }
        let mut ids: Vec<_> = required.into_iter().collect();
        ids.sort_unstable();

        // Roots and child names each contribute at most one dictionary record per node.
        let modules: Vec<_> = ids
            .iter()
            .filter(|id| id.parent().is_none())
            .map(DefinitionId::module)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let symbols: Vec<_> = ids
            .iter()
            .filter_map(DefinitionId::name)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut references = HashMap::with_capacity(ids.len());
        let mut nodes = Vec::with_capacity(ids.len());
        for id in ids {
            let reference = PortableDefinitionRef(nodes.len() as u32);
            let node = match id.parent() {
                None => PortableNode::Root(
                    modules.binary_search(id.module()).expect("selected module") as u32,
                ),
                Some(parent) => PortableNode::Child {
                    parent: *references
                        .get(parent)
                        .expect("canonical ancestors precede children"),
                    kind: id.kind().expect("child kind"),
                    name: symbols
                        .binary_search_by(|symbol| {
                            symbol.as_str().cmp(id.name().expect("child name"))
                        })
                        .expect("selected symbol") as u32,
                    occurrence: id.occurrence().expect("child occurrence"),
                },
            };
            nodes.push(node);
            references.insert(id, reference);
        }
        Ok(ContextFreeDefinitionEncoding {
            table: Self {
                modules,
                symbols,
                nodes,
            },
            references,
        })
    }

    /// Check structure and build shared context-free IDs.
    /// This does not validate declaration membership, ABI semantics, or authority.
    pub fn decode_context_free(
        &self,
    ) -> Result<ContextFreeDefinitionDecoding, PortableDefinitionError> {
        if !self.within_record_limit() {
            return Err(PortableDefinitionError::RecordLimit);
        }
        if !self.has_valid_dictionaries() {
            return Err(PortableDefinitionError::InvalidRecord);
        }
        let references = self.decode_references(
            || PortableDefinitionError::InvalidRecord,
            |node: ResolvedNode<'_, DefinitionId>| {
                match node {
                    ResolvedNode::Root(module) => DefinitionId::root(module.clone()),
                    ResolvedNode::Child {
                        parent,
                        kind,
                        name,
                        occurrence,
                    } => parent.child(kind, name, occurrence),
                }
                .map_err(PortableDefinitionError::from)
            },
        )?;
        Ok(ContextFreeDefinitionDecoding { references })
    }

    pub(super) fn within_record_limit(&self) -> bool {
        self.modules.len() <= MAX_PORTABLE_IDENTITY_RECORDS
            && self.symbols.len() <= MAX_PORTABLE_IDENTITY_RECORDS
            && self.nodes.len() <= MAX_PORTABLE_IDENTITY_RECORDS
    }

    pub(super) fn has_valid_dictionaries(&self) -> bool {
        let mut modules = HashSet::new();
        if self
            .modules
            .iter()
            .any(|module| !module.within_path_limit() || !modules.insert(module))
        {
            return false;
        }
        let mut symbols = HashSet::new();
        self.symbols.iter().all(|symbol| symbols.insert(symbol))
    }

    // With the dictionaries preflighted, both decoders check the same record
    // references, parent order and duplicate identities before exposing results.
    pub(super) fn decode_references<T: Clone + Eq + Hash, E>(
        &self,
        invalid_record: impl Fn() -> E,
        mut make_id: impl FnMut(ResolvedNode<'_, T>) -> Result<T, E>,
    ) -> Result<Vec<T>, E> {
        let mut references = Vec::with_capacity(self.nodes.len());
        let mut unique = HashSet::new();
        for node in &self.nodes {
            let resolved = match node {
                PortableNode::Root(module) => ResolvedNode::Root(
                    self.modules
                        .get(*module as usize)
                        .ok_or_else(&invalid_record)?,
                ),
                PortableNode::Child {
                    parent,
                    kind,
                    name,
                    occurrence,
                } => ResolvedNode::Child {
                    parent: references.get(parent.index()).ok_or_else(&invalid_record)?,
                    kind: *kind,
                    name: self
                        .symbols
                        .get(*name as usize)
                        .ok_or_else(&invalid_record)?,
                    occurrence: *occurrence,
                },
            };
            let id = make_id(resolved)?;
            if !unique.insert(id.clone()) {
                return Err(invalid_record());
            }
            references.push(id);
        }
        Ok(references)
    }
}

#[cfg(test)]
mod tests {
    use super::PortableDefinitionTable;
    use bincode::Options;

    #[test]
    fn table_length_prefix_is_bounded_before_elements_are_decoded() {
        let table = PortableDefinitionTable {
            modules: Vec::new(),
            symbols: Vec::new(),
            nodes: Vec::new(),
        };
        let codec = bincode::DefaultOptions::new().with_fixint_encoding();
        let mut bytes = codec.serialize(&table).unwrap();
        bytes[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        let error = codec
            .deserialize::<PortableDefinitionTable>(&bytes)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("portable identity record count limit exceeded")
        );
    }
}
