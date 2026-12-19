//! Canonical identity-only portable records. No process-local table ID is encoded.
use crate::{
    cancellation::CancellationToken,
    decode_limits::{bounded_slice, bounded_vec},
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionIdError, DefinitionName},
    },
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeSet, HashMap, HashSet};
use thiserror::Error;

/// Entries are indexed by a zero-based u32. No value is reserved in this table.
pub const MAX_PORTABLE_IDENTITY_RECORDS: usize = (u32::MAX as usize).saturating_add(1);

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

fn write_records<S: Serializer, T: Serialize>(
    values: &[T],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    bounded_slice(
        values,
        serializer,
        MAX_PORTABLE_IDENTITY_RECORDS,
        "portable identity record",
    )
}

/// Index into one portable definition table, not an in-memory definition ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PortableDefinitionRef(u32);

impl PortableDefinitionRef {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum PortableNode {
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
    #[serde(deserialize_with = "records", serialize_with = "write_records")]
    modules: Vec<ModuleIdentity>,
    #[serde(deserialize_with = "records", serialize_with = "write_records")]
    symbols: Vec<String>,
    #[serde(deserialize_with = "records", serialize_with = "write_records")]
    nodes: Vec<PortableNode>,
}

#[derive(Debug, Error)]
pub enum PortableDefinitionError {
    #[error("portable identity table exceeds its reference width or available storage")]
    RecordLimit,
    #[error("portable identity conversion cancelled")]
    Cancelled,
    #[error("invalid or duplicate portable identity record")]
    InvalidRecord,
    #[error("portable definition reference is outside the decoded table")]
    InvalidReference,
    #[error(transparent)]
    InvalidIdentity(#[from] DefinitionIdError),
}

/// Canonical wire table and its table-local references, including ancestors.
#[derive(Debug)]
pub struct DefinitionEncoding {
    pub table: PortableDefinitionTable,
    references: HashMap<DefinitionId, PortableDefinitionRef>,
}

impl DefinitionEncoding {
    /// Return this file's short index for a definition collected by the encoder.
    pub fn reference(
        &self,
        id: &DefinitionId,
    ) -> Result<PortableDefinitionRef, PortableDefinitionError> {
        self.references
            .get(id)
            .copied()
            .ok_or(PortableDefinitionError::InvalidReference)
    }
}

/// Temporary wire reference lookup. Resolved IDs do not depend on this lookup.
#[derive(Debug)]
pub struct DefinitionDecoding {
    references: Vec<DefinitionId>,
}

impl DefinitionDecoding {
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
    pub fn encode<'a>(
        ids: impl IntoIterator<Item = &'a DefinitionId>,
    ) -> Result<DefinitionEncoding, PortableDefinitionError> {
        let mut required = HashSet::new();
        for id in ids {
            let mut current = Some(id);
            while let Some(id) = current {
                required
                    .try_reserve(1)
                    .map_err(|_| PortableDefinitionError::RecordLimit)?;
                if !required.insert(id) {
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
            .map(|id| id.module())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let symbols: Vec<_> = ids
            .iter()
            .filter_map(|id| id.name())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let limit = PortableDefinitionError::RecordLimit;
        let mut references = HashMap::new();
        references.try_reserve(ids.len()).map_err(|_| limit)?;
        let mut nodes = Vec::new();
        nodes
            .try_reserve_exact(ids.len())
            .map_err(|_| PortableDefinitionError::RecordLimit)?;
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
            references.insert(id.clone(), reference);
        }
        Ok(DefinitionEncoding {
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
    pub fn decode(
        &self,
        cancel: &CancellationToken,
    ) -> Result<DefinitionDecoding, PortableDefinitionError> {
        cancel
            .check()
            .map_err(|_| PortableDefinitionError::Cancelled)?;
        if !self.within_record_limit() {
            return Err(PortableDefinitionError::RecordLimit);
        }
        let symbols = self.checked_symbols(cancel)?;
        let invalid = || PortableDefinitionError::InvalidRecord;
        let limit = || PortableDefinitionError::RecordLimit;
        let mut references: Vec<DefinitionId> = Vec::new();
        references
            .try_reserve_exact(self.nodes.len())
            .map_err(|_| limit())?;
        let mut unique = HashSet::new();
        unique.try_reserve(self.nodes.len()).map_err(|_| limit())?;
        for node in &self.nodes {
            cancel
                .check()
                .map_err(|_| PortableDefinitionError::Cancelled)?;
            let id = match *node {
                PortableNode::Root(module) => DefinitionId::root(
                    self.modules
                        .get(module as usize)
                        .ok_or_else(invalid)?
                        .clone(),
                )?,
                PortableNode::Child {
                    parent,
                    kind,
                    name,
                    occurrence,
                } => {
                    let symbol = symbols.get(name as usize).ok_or_else(invalid)?;
                    references
                        .get(parent.index())
                        .ok_or_else(invalid)?
                        .child_with_name(kind, || symbol.clone(), occurrence)?
                }
            };
            if !unique.insert(id.clone()) {
                return Err(invalid());
            }
            references.push(id);
        }
        Ok(DefinitionDecoding { references })
    }

    fn within_record_limit(&self) -> bool {
        self.modules.len() <= MAX_PORTABLE_IDENTITY_RECORDS
            && self.symbols.len() <= MAX_PORTABLE_IDENTITY_RECORDS
            && self.nodes.len() <= MAX_PORTABLE_IDENTITY_RECORDS
    }

    fn checked_symbols(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<DefinitionName>, PortableDefinitionError> {
        let invalid = PortableDefinitionError::InvalidRecord;
        let limit = || PortableDefinitionError::RecordLimit;
        let mut modules = HashSet::new();
        modules
            .try_reserve(self.modules.len())
            .map_err(|_| limit())?;
        for module in &self.modules {
            cancel
                .check()
                .map_err(|_| PortableDefinitionError::Cancelled)?;
            if !module.within_path_limit() || !modules.insert(module) {
                return Err(invalid);
            }
        }
        drop(modules);
        let mut names = Vec::new();
        names
            .try_reserve_exact(self.symbols.len())
            .map_err(|_| limit())?;
        let mut symbols = HashSet::new();
        symbols
            .try_reserve(self.symbols.len())
            .map_err(|_| limit())?;
        for symbol in &self.symbols {
            cancel
                .check()
                .map_err(|_| PortableDefinitionError::Cancelled)?;
            if !symbols.insert(symbol) {
                return Err(invalid);
            }
            names.push(DefinitionName::new(symbol));
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::MAX_IDENTITY_PATH_SEGMENTS;
    use bincode::Options;
    use std::{fmt::Write, iter::repeat_n};

    fn valid_table() -> PortableDefinitionTable {
        PortableDefinitionTable {
            modules: vec![ModuleIdentity::single_file("main")],
            symbols: vec!["Player".into(), "hp".into()],
            nodes: vec![
                PortableNode::Root(0),
                PortableNode::Child {
                    parent: PortableDefinitionRef(0),
                    kind: DefinitionKind::Struct,
                    name: 0,
                    occurrence: 0,
                },
                PortableNode::Child {
                    parent: PortableDefinitionRef(1),
                    kind: DefinitionKind::Field,
                    name: 1,
                    occurrence: 0,
                },
            ],
        }
    }

    #[test]
    fn decoded_children_share_spelling_across_occurrences() {
        let mut table = valid_table();
        let PortableNode::Child {
            parent, kind, name, ..
        } = table.nodes[1]
        else {
            panic!("table needs a child");
        };
        table.nodes.push(PortableNode::Child {
            parent,
            kind,
            name,
            occurrence: 1,
        });
        let cancel = CancellationToken::default();
        let decoded = table.decode(&cancel).unwrap();
        let first = decoded.resolve(PortableDefinitionRef(1)).unwrap();
        let second = decoded.resolve(PortableDefinitionRef(3)).unwrap();
        assert_ne!(first, second);
        assert!(std::ptr::eq(first.name().unwrap(), second.name().unwrap()));
        cancel.cancel();
        assert!(matches!(
            table.decode(&cancel),
            Err(PortableDefinitionError::Cancelled)
        ));
    }

    #[test]
    fn portable_tables_reject_missing_refs_cycles_and_duplicate_identities() {
        let valid = valid_table();
        assert!(valid.decode(&Default::default()).is_ok());
        let assert_invalid = |changed: PortableDefinitionTable| {
            assert!(matches!(
                changed.decode(&Default::default()),
                Err(PortableDefinitionError::InvalidRecord)
            ));
        };
        for invalid in [
            PortableNode::Root(1),
            PortableNode::Child {
                parent: PortableDefinitionRef(2),
                kind: DefinitionKind::Field,
                name: 1,
                occurrence: 0,
            },
            PortableNode::Child {
                parent: PortableDefinitionRef(0),
                kind: DefinitionKind::Field,
                name: 2,
                occurrence: 0,
            },
            PortableNode::Root(0),
        ] {
            let mut changed = valid.clone();
            changed.nodes[2] = invalid;
            assert_invalid(changed);
        }

        let mut changed = valid.clone();
        changed.nodes[1] = PortableNode::Child {
            parent: PortableDefinitionRef(2),
            kind: DefinitionKind::Field,
            name: 1,
            occurrence: 0,
        };
        // The later parent itself is valid and there is no cycle.
        changed.nodes[2] = valid.nodes[1].clone();
        assert_invalid(changed);

        let mut changed = valid.clone();
        changed.symbols.push("hp".into());
        assert_invalid(changed);
        let mut changed = valid.clone();
        changed.modules.push(changed.modules[0].clone());
        assert_invalid(changed);
        let mut changed = valid;
        changed.modules.push(
            ModuleIdentity::new("other", repeat_n("part", MAX_IDENTITY_PATH_SEGMENTS + 1)).unwrap(),
        );
        assert_invalid(changed);
    }

    #[test]
    fn portable_decoder_enforces_the_definition_depth_limit() {
        let mut table = valid_table();
        let child = |parent| PortableNode::Child {
            parent: PortableDefinitionRef(parent as u32),
            kind: DefinitionKind::Field,
            name: 1,
            occurrence: 0,
        };
        for parent in 2..MAX_IDENTITY_PATH_SEGMENTS {
            table.nodes.push(child(parent));
        }
        let at_limit = table
            .decode(&Default::default())
            .unwrap()
            .resolve(PortableDefinitionRef(MAX_IDENTITY_PATH_SEGMENTS as u32))
            .unwrap();
        assert_eq!(at_limit.depth(), MAX_IDENTITY_PATH_SEGMENTS);

        table.nodes.push(child(MAX_IDENTITY_PATH_SEGMENTS));
        assert!(matches!(
            table.decode(&Default::default()),
            Err(PortableDefinitionError::InvalidIdentity(_))
        ));
    }

    #[test]
    fn encoding_preserves_legacy_bytes_and_short_reference_order() {
        // Captured from the pre-FA01 table encoder, before deleting that path.
        const LEGACY_HEX: &str = concat!(
            "02000000000000001400000000000000736f757263652d66696c653a3664363136393665000000000000",
            "00001600000000000000736f757263652d66696c653a3666373436383635373200000000000000000300",
            "0000000000000500000000000000416c70686104000000000000005a6574610200000000000000687007",
            "000000000000000000000000000000010000000000000000000000010000000000000001000000000000",
            "000300000000000000000000000100000000000000030000000100000000000000010000000000000003",
            "000000010000000100000001000000040000000400000002000000000000000000000001000000",
        );
        let root = DefinitionId::root(ModuleIdentity::single_file("main")).unwrap();
        let other = DefinitionId::root(ModuleIdentity::single_file("other")).unwrap();
        let function = root.child(DefinitionKind::Function, "Zeta", 0).unwrap();
        let earlier = root.child(DefinitionKind::Struct, "Zeta", 0).unwrap();
        let later = root.child(DefinitionKind::Struct, "Zeta", 1).unwrap();
        let sibling = root.child(DefinitionKind::Struct, "Alpha", 0).unwrap();
        let field = later.child(DefinitionKind::Field, "hp", 0).unwrap();
        let independent_field =
            DefinitionId::from_segments(field.module().clone(), field.segments()).unwrap();
        let encoding = PortableDefinitionTable::encode([
            &other,
            &field,
            &earlier,
            &sibling,
            &function,
            &independent_field,
        ])
        .unwrap();
        let bytes = bincode::serialize(&encoding.table).unwrap();
        let mut hex = String::new();
        for byte in &bytes {
            write!(hex, "{byte:02x}").unwrap();
        }
        assert_eq!(hex, LEGACY_HEX);
        let round_trip: PortableDefinitionTable = bincode::deserialize(&bytes).unwrap();
        let decoding = round_trip.decode(&Default::default()).unwrap();
        let included = [root, function, sibling, earlier, later, field, other];
        for (index, id) in included.iter().enumerate() {
            let reference = PortableDefinitionRef(index as u32);
            assert_eq!(encoding.reference(id).unwrap(), reference);
            assert_eq!(&decoding.resolve(reference).unwrap(), id);
        }
        assert!(matches!(
            decoding.resolve(PortableDefinitionRef(included.len() as u32)),
            Err(PortableDefinitionError::InvalidReference)
        ));
    }

    #[test]
    fn table_length_prefix_is_bounded_before_elements_are_decoded() {
        let table = PortableDefinitionTable {
            modules: Vec::new(),
            symbols: Vec::new(),
            nodes: Vec::new(),
        };
        let codec = bincode::DefaultOptions::new().with_fixint_encoding();
        let mut bytes = codec.serialize(&table).unwrap();
        bytes[..8].copy_from_slice(&(u64::from(u32::MAX) + 2).to_le_bytes());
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
