//! Temporary adapter between portable records and table-scoped definition IDs.
use crate::identity::{
    table::{
        DefinitionId, DefinitionIndex, DefinitionRemap, DefinitionTable, DefinitionTableBuilder,
        DefinitionTableError, DefinitionTableId, DefinitionView, Node,
    },
    wire::{
        MAX_PORTABLE_IDENTITY_RECORDS, PortableDefinitionRef, PortableDefinitionTable,
        PortableNode, ResolvedNode,
    },
};
use std::collections::{BTreeSet, HashMap, HashSet};

pub struct DefinitionEncoding {
    pub table: PortableDefinitionTable,
    owner: DefinitionTableId,
    references: HashMap<DefinitionIndex, PortableDefinitionRef>,
}

impl DefinitionEncoding {
    pub fn reference(
        &self,
        id: DefinitionId,
    ) -> Result<PortableDefinitionRef, DefinitionTableError> {
        if id.table() != self.owner {
            return Err(DefinitionTableError::ForeignTable);
        }
        self.references
            .get(&id.index)
            .copied()
            .ok_or(DefinitionTableError::UnmappedDefinition)
    }
}

pub struct DefinitionDecoding {
    pub table: DefinitionTable,
    references: Vec<DefinitionId>,
}

impl DefinitionDecoding {
    pub fn resolve(
        &self,
        reference: PortableDefinitionRef,
    ) -> Result<DefinitionId, DefinitionTableError> {
        self.references
            .get(reference.index())
            .copied()
            .ok_or(DefinitionTableError::InvalidIndex)
    }

    pub fn import_into(
        &self,
        target: &mut DefinitionTableBuilder,
    ) -> Result<DefinitionRemap, DefinitionTableError> {
        target.import(&self.table, self.references.iter().copied())
    }
}

impl DefinitionTable {
    /// Encode only requested definitions and ancestors, ordered by exact identity.
    pub fn encode(
        &self,
        ids: impl IntoIterator<Item = DefinitionId>,
    ) -> Result<DefinitionEncoding, DefinitionTableError> {
        let mut required = HashSet::new();
        for id in ids {
            self.resolve(id)?;
            let mut index = id.index;
            loop {
                if !required.insert(index) {
                    break;
                }
                match self.data.nodes[index.0 as usize] {
                    Node::Root(_) => break,
                    Node::Child { parent, .. } => index = parent,
                }
            }
        }
        if required.len() > MAX_PORTABLE_IDENTITY_RECORDS {
            return Err(DefinitionTableError::PortableLimit);
        }
        let mut definitions: Vec<_> = required
            .into_iter()
            .map(|index| DefinitionView {
                data: &self.data,
                index,
            })
            .collect();
        definitions.sort_unstable_by(|left, right| {
            left.module()
                .cmp(right.module())
                .then_with(|| left.segments().cmp(right.segments()))
        });
        let modules: Vec<_> = definitions
            .iter()
            .map(|view| view.module())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let symbols: Vec<_> = definitions
            .iter()
            .filter_map(|view| view.last().map(|part| part.name))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect();
        if modules.len() > MAX_PORTABLE_IDENTITY_RECORDS
            || symbols.len() > MAX_PORTABLE_IDENTITY_RECORDS
        {
            return Err(DefinitionTableError::PortableLimit);
        }
        let mut references = HashMap::new();
        let mut nodes = Vec::with_capacity(definitions.len());
        for view in definitions {
            let index = view.index;
            let reference = PortableDefinitionRef(nodes.len() as u32);
            let node = match self.data.nodes[index.0 as usize] {
                Node::Root(_) => PortableNode::Root(
                    modules
                        .binary_search(view.module())
                        .expect("selected module") as u32,
                ),
                Node::Child {
                    parent,
                    kind,
                    name,
                    occurrence,
                } => PortableNode::Child {
                    parent: *references
                        .get(&parent)
                        .expect("canonical ancestors precede children"),
                    kind,
                    name: symbols
                        .binary_search_by(|symbol| {
                            symbol.as_str().cmp(&self.data.symbols[name.0 as usize])
                        })
                        .expect("selected symbol") as u32,
                    occurrence,
                },
            };
            nodes.push(node);
            references.insert(index, reference);
        }
        Ok(DefinitionEncoding {
            table: PortableDefinitionTable {
                modules,
                symbols,
                nodes,
            },
            owner: self.id,
            references,
        })
    }
}

impl PortableDefinitionTable {
    /// Resolve only after validating all structure; callers still validate ABI semantics.
    pub fn decode(&self) -> Result<DefinitionDecoding, DefinitionTableError> {
        if !self.within_record_limit() {
            return Err(DefinitionTableError::PortableLimit);
        }
        if !self.has_valid_dictionaries() {
            return Err(DefinitionTableError::InvalidPortableRecord);
        }
        let mut builder = DefinitionTableBuilder::new()?;
        let references = self.decode_references(
            || DefinitionTableError::InvalidPortableRecord,
            |node| match node {
                ResolvedNode::Root(module) => builder.intern_root(module),
                ResolvedNode::Child {
                    parent,
                    kind,
                    name,
                    occurrence,
                } => builder.intern_child(*parent, kind, name, occurrence),
            },
        )?;
        Ok(DefinitionDecoding {
            table: builder.freeze(),
            references,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::identity::{
        DefinitionKind, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
        definition::DefinitionId,
        table::{DefinitionTableBuilder, DefinitionTableError},
        wire::{
            PortableDefinitionError, PortableDefinitionRef, PortableDefinitionTable, PortableNode,
        },
    };
    use std::iter::repeat_n;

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
    fn portable_tables_reject_missing_refs_cycles_and_duplicate_identities() {
        let valid = valid_table();
        assert!(valid.decode().is_ok());
        assert!(valid.decode_context_free().is_ok());
        let assert_invalid = |changed: PortableDefinitionTable| {
            assert_eq!(
                changed.decode().err(),
                Some(DefinitionTableError::InvalidPortableRecord)
            );
            assert!(matches!(
                changed.decode_context_free(),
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
    fn portable_decoders_enforce_the_definition_depth_limit() {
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
        assert!(table.decode().is_ok());
        let at_limit = table
            .decode_context_free()
            .unwrap()
            .resolve(PortableDefinitionRef(MAX_IDENTITY_PATH_SEGMENTS as u32))
            .unwrap();
        assert_eq!(at_limit.depth(), MAX_IDENTITY_PATH_SEGMENTS);

        table.nodes.push(child(MAX_IDENTITY_PATH_SEGMENTS));
        assert_eq!(table.decode().err(), Some(DefinitionTableError::PathLimit));
        assert!(matches!(
            table.decode_context_free(),
            Err(PortableDefinitionError::InvalidIdentity(_))
        ));
    }

    #[test]
    fn context_free_encoding_matches_legacy_bytes_and_references() {
        let mut builder = DefinitionTableBuilder::new().unwrap();
        let other = builder
            .intern_root(&ModuleIdentity::single_file("other"))
            .unwrap();
        let root = builder
            .intern_root(&ModuleIdentity::single_file("main"))
            .unwrap();
        let later = builder
            .intern_child(root, DefinitionKind::Struct, "Zeta", 1)
            .unwrap();
        let field = builder
            .intern_child(later, DefinitionKind::Field, "hp", 0)
            .unwrap();
        let earlier = builder
            .intern_child(root, DefinitionKind::Struct, "Zeta", 0)
            .unwrap();
        let sibling = builder
            .intern_child(root, DefinitionKind::Struct, "Alpha", 0)
            .unwrap();
        let function = builder
            .intern_child(root, DefinitionKind::Function, "Zeta", 0)
            .unwrap();
        let table = builder.freeze();
        let to_context_free = |id| {
            let view = table.resolve(id).unwrap();
            let mut id = DefinitionId::root(view.module().clone()).unwrap();
            for part in view.segments() {
                id = id.child(part.kind, part.name, part.occurrence).unwrap();
            }
            id
        };
        let requested = [other, field, earlier, sibling, function];
        let legacy = table.encode(requested).unwrap();
        let encoding = PortableDefinitionTable::encode_context_free(
            requested
                .into_iter()
                .rev()
                .chain([field])
                .map(to_context_free),
        )
        .unwrap();
        let bytes = bincode::serialize(&encoding.table).unwrap();
        assert_eq!(bytes, bincode::serialize(&legacy.table).unwrap());
        let round_trip: PortableDefinitionTable = bincode::deserialize(&bytes).unwrap();
        let decoding = round_trip.decode_context_free().unwrap();
        let included = [root, function, sibling, earlier, later, field, other];
        assert_eq!(encoding.references.len(), included.len());
        for scoped_id in included {
            let id = to_context_free(scoped_id);
            let reference = legacy.reference(scoped_id).unwrap();
            assert_eq!(encoding.references[&id], reference);
            assert_eq!(decoding.resolve(reference).unwrap(), id);
        }
        assert!(matches!(
            decoding.resolve(PortableDefinitionRef(included.len() as u32)),
            Err(PortableDefinitionError::InvalidReference)
        ));
    }

    #[test]
    fn decoded_references_are_checked_and_can_be_imported() {
        let decoded = valid_table().decode().unwrap();
        let hp = decoded.resolve(PortableDefinitionRef(2)).unwrap();
        assert_eq!(
            decoded.table.resolve(hp).unwrap().last().unwrap().name,
            "hp"
        );
        assert_eq!(
            decoded.resolve(PortableDefinitionRef(3)),
            Err(DefinitionTableError::InvalidIndex)
        );
        let mut target = DefinitionTableBuilder::new().unwrap();
        let mapping = decoded.import_into(&mut target).unwrap();
        assert_eq!(
            decoded.table.resolve(hp).unwrap().to_name(),
            target.resolve(mapping.map(hp).unwrap()).unwrap().to_name()
        );
    }
}
