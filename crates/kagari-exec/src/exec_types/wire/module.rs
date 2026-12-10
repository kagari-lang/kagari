//! File-local module ABI facts, function identities and interface table applications.
use crate::{
    declarations::wire::{
        declarations::{TraitDefRecord, TypeDeclarationRecord},
        leaf::NominalTyRecord,
        native::NativeDeclarationRecord,
    },
    exec_types::{
        CallableAdapterKey, ClosureKind, ConcreteFunctionIdentity, GeneratedEntry,
        InterfaceTableApplication, MAX_EXECUTABLE_NESTING, ModuleContract, TraitContract,
        bridges::{BridgeWrapper, ProtocolHelper},
        identity::wire_error,
        key_limits::{visit_identity_nodes, visit_node_resources},
        named::wire::{FunctionOriginRecord, NamedDeclarationRecord},
        wire::{PublicItemRecord, bridge::InterfaceTableKeyRecord},
    },
    type_wire::WireType,
};
use kagari_base::{
    cancellation::CancellationToken,
    decode_limits::{bounded_slice, bounded_vec},
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::{language::Protocol, ty::Ty};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::Arc;

/// File-local ModuleContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct ModuleContractRecord {
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    native_declarations: Vec<NativeDeclarationRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    public_items: Vec<PublicItemRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    private_types: Vec<TypeDeclarationRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    named_declarations: Vec<NamedDeclarationRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::table",
        serialize_with = "crate::decode_limits::write_table"
    )]
    function_origins: Vec<FunctionOriginRecord<ConcreteFunctionIdentityRecord>>,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    trait_references: Vec<TraitContractRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    trait_contracts: Vec<TraitContractRecord>,
}

impl ModuleContractRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &ModuleContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            native_declarations: value
                .native_declarations
                .iter()
                .map(|value| NativeDeclarationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            public_items: value
                .public_items
                .iter()
                .map(|value| PublicItemRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            private_types: value
                .private_types
                .iter()
                .map(|value| TypeDeclarationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            named_declarations: value
                .named_declarations
                .iter()
                .map(|value| NamedDeclarationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            function_origins: value
                .function_origins
                .iter()
                .map(|value| FunctionOriginRecord::encode_local(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_references: value
                .trait_references
                .iter()
                .map(|value| TraitContractRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_contracts: value
                .trait_contracts
                .iter()
                .map(|value| TraitContractRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ModuleContract, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(ModuleContract {
            native_declarations: self
                .native_declarations
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            public_items: self
                .public_items
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            private_types: self
                .private_types
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            named_declarations: self
                .named_declarations
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            function_origins: self
                .function_origins
                .into_iter()
                .map(|value| value.decode_local(decoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_references: self
                .trait_references
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_contracts: self
                .trait_contracts
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// File-local TraitContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct TraitContractRecord {
    declaration: PortableDefinitionRef,
    abi: TraitDefRecord,
}

impl TraitContractRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &TraitContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            abi: TraitDefRecord::encode(&value.abi, encoding, cancel)?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<TraitContract, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(TraitContract {
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            abi: self.abi.decode(decoding, cancel)?,
        })
    }
}

/// File-local concrete function identity, ordered from the base function to the
/// requested instance. Lexical entries refer to the immediately preceding node;
/// a terminal helper is a single node with no parent.
#[derive(Serialize, Deserialize)]
pub struct ConcreteFunctionIdentityRecord {
    #[serde(
        deserialize_with = "deserialize_identity_nodes",
        serialize_with = "serialize_identity_nodes"
    )]
    nodes: Vec<FunctionIdentityNode>,
}

#[derive(Serialize, Deserialize)]
struct FunctionIdentityNode {
    declaration: PortableDefinitionRef,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    arguments: Vec<WireType>,
    generated: Option<GeneratedEntryRecord>,
}

#[derive(Serialize, Deserialize)]
struct GeneratedEntryRecord {
    parent: Option<u32>,
    role: GeneratedRoleRecord,
}

#[derive(Serialize, Deserialize)]
enum GeneratedRoleRecord {
    CallableAdapter {
        site: u32,
        receiver: WireType,
        interface: NominalTyRecord,
    },
    Closure {
        site: u32,
        kind: ClosureKind,
    },
    AsyncResume,
    BridgeWrapper {
        table: InterfaceTableKeyRecord,
        member: PortableDefinitionRef,
    },

    ClosedProtocolHelper {
        protocol: Protocol,
        receiver: WireType,
        interface: Option<NominalTyRecord>,
    },
    RelocatedLocal {
        authored: PortableDefinitionRef,
    },
}

impl GeneratedRoleRecord {
    fn encode(
        entry: &GeneratedEntry,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(match entry {
            GeneratedEntry::CallableAdapter(adapter) => Self::CallableAdapter {
                site: adapter.site,
                receiver: WireType::encode(&adapter.receiver, encoding, cancel)?,
                interface: NominalTyRecord::encode(&adapter.interface, encoding, cancel)?,
            },
            GeneratedEntry::Closure { site, kind, .. } => Self::Closure {
                site: *site,
                kind: *kind,
            },
            GeneratedEntry::AsyncResume { .. } => Self::AsyncResume,
            GeneratedEntry::RelocatedLocal { authored } => Self::RelocatedLocal {
                authored: encoding.reference(authored).map_err(wire_error)?,
            },
            GeneratedEntry::BridgeWrapper(wrapper) => Self::BridgeWrapper {
                table: InterfaceTableKeyRecord::encode(&wrapper.table, encoding, cancel)?,
                member: encoding.reference(&wrapper.member).map_err(wire_error)?,
            },
            GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                protocol,
                receiver,
                interface,
            }) => Self::ClosedProtocolHelper {
                protocol: *protocol,
                receiver: WireType::encode(receiver, encoding, cancel)?,
                interface: interface
                    .as_ref()
                    .map(|interface| NominalTyRecord::encode(interface, encoding, cancel))
                    .transpose()?,
            },
        })
    }

    fn decode(
        self,
        parent: Option<ConcreteFunctionIdentity>,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<GeneratedEntry, DefinitionReferenceError> {
        Ok(match (self, parent) {
            (
                Self::CallableAdapter {
                    site,
                    receiver,
                    interface,
                },
                Some(parent),
            ) => GeneratedEntry::CallableAdapter(CallableAdapterKey {
                owner: Arc::new(parent),
                site,
                receiver: receiver.decode(decoding, cancel)?,
                interface: interface.decode(decoding, cancel)?,
            }),
            (Self::Closure { site, kind }, Some(parent)) => GeneratedEntry::Closure {
                owner: Arc::new(parent),
                site,
                kind,
            },
            (Self::AsyncResume, Some(parent)) => GeneratedEntry::AsyncResume {
                factory: Arc::new(parent),
            },
            (Self::RelocatedLocal { authored }, None) => GeneratedEntry::RelocatedLocal {
                authored: decoding.resolve(authored).map_err(wire_error)?,
            },
            (Self::BridgeWrapper { table, member }, None) => {
                GeneratedEntry::BridgeWrapper(BridgeWrapper {
                    table: table.decode(decoding, cancel)?,
                    member: decoding.resolve(member).map_err(wire_error)?,
                })
            }
            (
                Self::ClosedProtocolHelper {
                    protocol,
                    receiver,
                    interface,
                },
                None,
            ) => GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                protocol,
                receiver: receiver.decode(decoding, cancel)?,
                interface: interface
                    .map(|interface| interface.decode(decoding, cancel))
                    .transpose()?,
            }),
            _ => return Err(DefinitionReferenceError::InvalidContract),
        })
    }
}

impl ConcreteFunctionIdentityRecord {
    /// Encode the bounded owner chain using the file's definition table.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &ConcreteFunctionIdentity,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let mut chain = Vec::new();
        visit_identity_nodes(value, |node| {
            check_cancel(cancel)?;
            chain.push(node);
            Ok(())
        })
        .map_err(|error| match error {
            DefinitionReferenceError::LimitExceeded => DefinitionReferenceError::InvalidContract,
            other => other,
        })?;

        let mut nodes = Vec::with_capacity(chain.len());
        for value in chain.into_iter().rev() {
            visit_node_resources(value, &mut |_| Ok::<_, DefinitionReferenceError>(()))?;
            let (declaration, arguments) =
                encode_application(&value.declaration, &value.arguments, encoding, cancel)?;
            let generated = match value.generated.as_deref() {
                Some(entry) => Some(GeneratedEntryRecord {
                    parent: entry.enclosing().map(|_| (nodes.len() - 1) as u32),
                    role: GeneratedRoleRecord::encode(entry, encoding, cancel)?,
                }),
                None => None,
            };
            nodes.push(FunctionIdentityNode {
                declaration,
                arguments,
                generated,
            });
        }
        Ok(Self { nodes })
    }

    /// Resolve file-local references and reconstruct the canonical owner chain.
    /// Returns an invalid contract for an empty, oversized, or mislinked chain.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ConcreteFunctionIdentity, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let invalid = DefinitionReferenceError::InvalidContract;
        if self.nodes.len() > MAX_EXECUTABLE_NESTING {
            return Err(invalid);
        }

        let single = self.nodes.len() == 1;
        let mut identity = None;
        for (index, node) in self.nodes.into_iter().enumerate() {
            check_cancel(cancel)?;
            let generated = match (node.generated, identity) {
                (None, None) => None,
                (Some(entry), None)
                    if entry.parent.is_none()
                        && (single
                            || matches!(
                                entry.role,
                                GeneratedRoleRecord::RelocatedLocal { .. }
                            )) =>
                {
                    Some(Arc::new(entry.role.decode(None, decoding, cancel)?))
                }
                (Some(entry), Some(parent))
                    if index
                        .checked_sub(1)
                        .is_some_and(|index| entry.parent == Some(index as u32)) =>
                {
                    Some(Arc::new(entry.role.decode(
                        Some(parent),
                        decoding,
                        cancel,
                    )?))
                }
                _ => return Err(invalid),
            };
            let (declaration, arguments) =
                decode_application(node.declaration, node.arguments, decoding, cancel)?;
            identity = Some(ConcreteFunctionIdentity {
                declaration,
                arguments,
                generated,
            });
        }
        identity.ok_or(invalid)
    }
}

fn deserialize_identity_nodes<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<FunctionIdentityNode>, D::Error> {
    bounded_vec(
        deserializer,
        MAX_EXECUTABLE_NESTING,
        "function identity node",
    )
}

fn serialize_identity_nodes<S: Serializer>(
    values: &[FunctionIdentityNode],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    bounded_slice(
        values,
        serializer,
        MAX_EXECUTABLE_NESTING,
        "function identity node",
    )
}

/// File-local interface table application; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct InterfaceTableApplicationRecord {
    key: InterfaceTableKeyRecord,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    arguments: Vec<WireType>,
}

impl InterfaceTableApplicationRecord {
    /// Encode the table declaration and arguments using the file's definition table.
    pub fn encode(
        value: &InterfaceTableApplication,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            key: InterfaceTableKeyRecord::encode(&value.key, encoding, cancel)?,
            arguments: value
                .arguments
                .iter()
                .map(|ty| {
                    WireType::encode(ty, encoding, cancel).map_err(DefinitionReferenceError::from)
                })
                .collect::<Result<_, _>>()?,
        })
    }

    /// Resolve file-local references. The caller verifies table membership and bounds.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceTableApplication, DefinitionReferenceError> {
        Ok(InterfaceTableApplication {
            key: self.key.decode(decoding, cancel)?,
            arguments: self
                .arguments
                .into_iter()
                .map(|ty| {
                    ty.decode(decoding, cancel)
                        .map_err(DefinitionReferenceError::from)
                })
                .collect::<Result<_, _>>()?,
        })
    }
}

fn encode_application(
    declaration: &DefinitionId,
    arguments: &[Ty],
    encoding: &DefinitionEncoding,
    cancel: &CancellationToken,
) -> Result<(PortableDefinitionRef, Vec<WireType>), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let declaration = encoding.reference(declaration).map_err(wire_error)?;
    let arguments = arguments
        .iter()
        .map(|value| {
            WireType::encode(value, encoding, cancel).map_err(DefinitionReferenceError::from)
        })
        .collect::<Result<_, _>>()?;
    Ok((declaration, arguments))
}

fn decode_application(
    declaration: PortableDefinitionRef,
    arguments: Vec<WireType>,
    decoding: &DefinitionDecoding,
    cancel: &CancellationToken,
) -> Result<(DefinitionId, Vec<Ty>), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let declaration = decoding.resolve(declaration).map_err(wire_error)?;
    let arguments = arguments
        .into_iter()
        .map(|value| {
            value
                .decode(decoding, cancel)
                .map_err(DefinitionReferenceError::from)
        })
        .collect::<Result<_, _>>()?;
    Ok((declaration, arguments))
}

#[cfg(test)]
mod tests {
    use super::{ConcreteFunctionIdentityRecord, InterfaceTableApplicationRecord};
    use crate::exec_types::{
        CallableAdapterKey, ClosureKind, ConcreteFunctionIdentity, GeneratedEntry,
        InterfaceTableApplication, MAX_EXECUTABLE_NESTING,
    };
    use crate::{decode_limits::MAX_NESTED_RECORDS, exec_types::bridges::InterfaceTableKey};
    use bincode::{DefaultOptions, Options};
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{
            DefinitionKind, ModuleIdentity,
            definition::DefinitionId,
            references::DefinitionReferenceError,
            wire::{DefinitionEncoding, PortableDefinitionTable},
        },
    };
    use kagari_types::{
        scalar::BuiltinType,
        ty::{NominalTy, Ty},
    };
    use std::sync::Arc;

    fn identity_chain(depth: usize) -> (ConcreteFunctionIdentity, DefinitionEncoding) {
        let root = DefinitionId::root(ModuleIdentity::single_file("adapter-wire.kgr")).unwrap();
        let base = root.child(DefinitionKind::Function, "build", 0).unwrap();
        let interface = root.child(DefinitionKind::Trait, "Target", 0).unwrap();
        let output = interface
            .child(DefinitionKind::AssociatedType, "Output", 0)
            .unwrap();
        let encoding = PortableDefinitionTable::encode(&[
            base.clone(),
            root.clone(),
            interface.clone(),
            output.clone(),
        ])
        .unwrap();
        let interface = NominalTy {
            declaration: interface,
            arguments: vec![Ty::builtin(BuiltinType::Bool)],
            associated_types: [(output, Ty::builtin(BuiltinType::I32))].into(),
        };
        let mut value = ConcreteFunctionIdentity {
            declaration: base,
            arguments: vec![Ty::builtin(BuiltinType::Bool)],
            generated: None,
        };
        for site in 1..depth {
            let owner = Arc::new(value);
            let kind = match site % 5 {
                1 => GeneratedEntry::Closure {
                    owner,
                    site: site as u32,
                    kind: ClosureKind::AsyncFactory,
                },
                2 => GeneratedEntry::AsyncResume { factory: owner },
                3 => GeneratedEntry::Closure {
                    owner,
                    site: site as u32,
                    kind: ClosureKind::AsyncBlock,
                },
                4 => GeneratedEntry::Closure {
                    owner,
                    site: site as u32,
                    kind: ClosureKind::Sync,
                },
                _ => GeneratedEntry::CallableAdapter(CallableAdapterKey {
                    owner,
                    site: site as u32,
                    receiver: Ty::tuple(vec![Ty::builtin(BuiltinType::I32)]),
                    interface: interface.clone(),
                }),
            };
            value = ConcreteFunctionIdentity {
                declaration: root.clone(),
                arguments: vec![],
                generated: Some(Arc::new(kind)),
            };
        }
        (value, encoding)
    }

    #[test]
    fn concrete_identity_round_trips_at_the_nesting_limit() {
        let (value, encoding) = identity_chain(MAX_EXECUTABLE_NESTING);
        let decoding = encoding.table.decode().unwrap();
        let cancel = CancellationToken::default();
        let codec = DefaultOptions::new().with_fixint_encoding();
        let record = ConcreteFunctionIdentityRecord::encode(&value, &encoding, &cancel).unwrap();
        let bytes = codec.serialize(&record).unwrap();
        let decoded: ConcreteFunctionIdentityRecord = codec.deserialize(&bytes).unwrap();
        assert_eq!(decoded.nodes.len(), MAX_EXECUTABLE_NESTING);
        assert_eq!(decoded.decode(&decoding, &cancel).unwrap(), value);

        cancel.cancel();
        assert!(matches!(
            ConcreteFunctionIdentityRecord::encode(&value, &encoding, &cancel),
            Err(DefinitionReferenceError::Cancelled)
        ));
        assert!(matches!(
            record.decode(&decoding, &cancel),
            Err(DefinitionReferenceError::Cancelled)
        ));
    }

    #[test]
    fn concrete_identity_rejects_oversized_count_before_reading_nodes() {
        let count = (MAX_EXECUTABLE_NESTING as u64 + 1).to_le_bytes();
        let error = DefaultOptions::new()
            .with_fixint_encoding()
            .with_little_endian()
            .deserialize::<ConcreteFunctionIdentityRecord>(&count)
            .err()
            .expect("oversized count must fail before reading nodes");
        assert!(
            error
                .to_string()
                .contains("function identity node count limit exceeded")
        );
    }

    #[test]
    fn concrete_identity_rejects_overdeep_chains_without_serde() {
        let (value, encoding) = identity_chain(MAX_EXECUTABLE_NESTING + 1);
        let decoding = encoding.table.decode().unwrap();
        let cancel = CancellationToken::default();
        assert!(matches!(
            ConcreteFunctionIdentityRecord::encode(&value, &encoding, &cancel),
            Err(DefinitionReferenceError::InvalidContract)
        ));

        let owner = value.enclosing().unwrap();
        let encode_owner =
            || ConcreteFunctionIdentityRecord::encode(owner, &encoding, &cancel).unwrap();
        let mut record = encode_owner();
        let mut extra = encode_owner().nodes.pop().unwrap();
        extra.generated.as_mut().unwrap().parent = Some((MAX_EXECUTABLE_NESTING - 1) as u32);
        record.nodes.push(extra);
        assert!(matches!(
            record.decode(&decoding, &cancel),
            Err(DefinitionReferenceError::InvalidContract)
        ));
    }

    #[test]
    fn concrete_identity_encode_enforces_the_decoder_vector_limit_in_owners() {
        let (mut base, encoding) = identity_chain(1);
        let cancel = CancellationToken::default();
        base.arguments
            .resize(MAX_NESTED_RECORDS, Ty::builtin(BuiltinType::Bool));
        let closure = |owner: ConcreteFunctionIdentity| ConcreteFunctionIdentity {
            declaration: owner.declaration.parent().unwrap().clone(),
            arguments: vec![],
            generated: Some(Arc::new(GeneratedEntry::Closure {
                owner: Arc::new(owner),
                site: 1,
                kind: ClosureKind::Sync,
            })),
        };
        let codec = DefaultOptions::new().with_fixint_encoding();
        let value = closure(base.clone());
        let record = ConcreteFunctionIdentityRecord::encode(&value, &encoding, &cancel).unwrap();
        let bytes = codec.serialize(&record).unwrap();
        let decoded: ConcreteFunctionIdentityRecord = codec.deserialize(&bytes).unwrap();
        assert_eq!(
            decoded
                .decode(&encoding.table.decode().unwrap(), &cancel)
                .unwrap(),
            value
        );

        base.arguments.push(Ty::builtin(BuiltinType::Bool));
        assert!(matches!(
            ConcreteFunctionIdentityRecord::encode(&closure(base), &encoding, &cancel),
            Err(DefinitionReferenceError::LimitExceeded)
        ));
    }

    #[test]
    fn concrete_identity_rejects_noncanonical_parent_links() {
        let (value, encoding) = identity_chain(4);
        let decoding = encoding.table.decode().unwrap();
        let cancel = CancellationToken::default();
        let codec = DefaultOptions::new().with_fixint_encoding();
        let fresh_record =
            || ConcreteFunctionIdentityRecord::encode(&value, &encoding, &cancel).unwrap();
        let assert_invalid = |record| {
            let bytes = codec.serialize(&record).unwrap();
            let record: ConcreteFunctionIdentityRecord = codec.deserialize(&bytes).unwrap();
            assert!(matches!(
                record.decode(&decoding, &cancel),
                Err(DefinitionReferenceError::InvalidContract)
            ));
        };

        // At node 2 only node 1 is legal, not a skipped ancestor, self, later node, or absent node.
        for parent in [0, 2, 3, u32::MAX] {
            let mut record = fresh_record();
            record.nodes[2].generated.as_mut().unwrap().parent = Some(parent);
            assert_invalid(record);
        }

        let mut record = fresh_record();
        record.nodes[0].generated = record.nodes[1].generated.take();
        assert_invalid(record);

        let mut record = fresh_record();
        record.nodes[1].generated = None;
        assert_invalid(record);

        assert_invalid(ConcreteFunctionIdentityRecord { nodes: Vec::new() });
    }

    #[test]
    fn table_application_round_trips_the_owner_and_ordered_concrete_arguments() {
        let root = DefinitionId::root(ModuleIdentity::single_file("table-wire.kgr")).unwrap();
        let owner = root.child(DefinitionKind::Impl, "Read", 0).unwrap();
        let application = InterfaceTableApplication {
            key: InterfaceTableKey::Authored(owner.clone()),
            arguments: vec![Ty::builtin(BuiltinType::I64), Ty::builtin(BuiltinType::I32)],
        };
        let encoding = PortableDefinitionTable::encode([&owner]).unwrap();
        let decoding = encoding.table.decode().unwrap();
        let cancel = CancellationToken::default();
        let codec = DefaultOptions::new().with_fixint_encoding();
        let record =
            InterfaceTableApplicationRecord::encode(&application, &encoding, &cancel).unwrap();
        let bytes = codec.serialize(&record).unwrap();
        let decoded: InterfaceTableApplicationRecord = codec.deserialize(&bytes).unwrap();
        assert_eq!(decoded.decode(&decoding, &cancel).unwrap(), application);
    }
}
