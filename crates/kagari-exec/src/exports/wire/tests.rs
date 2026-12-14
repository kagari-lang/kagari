use super::*;
use crate::decode_limits::MAX_NESTED_RECORDS;
use bincode::Options;
use kagari_base::identity::wire::PortableDefinitionTable;
use kagari_base::identity::{
    DefinitionKind, definition::DefinitionId, references::DefinitionReferences,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
    },
};
use std::collections::{BTreeMap, HashSet};

#[test]
fn wire_rejects_duplicate_export_records_and_foreign_references() {
    let root = ModuleIdentity::single_file("exports");
    let declaration = DefinitionId::root(root.clone())
        .unwrap()
        .child(DefinitionKind::Function, "f", 0)
        .unwrap();
    let encoding = PortableDefinitionTable::encode([&declaration]).unwrap();
    let decoding = encoding.table.clone().decode().unwrap();
    let reference = encoding.reference(&declaration).unwrap();
    for corruption in 0..9 {
        let namespace = || NamespaceRecord {
            identity: root.clone(),
            modules: vec![],
            functions: vec![("f".into(), reference)],
            types: vec![("T".into(), TypeExportRecord::OpenAlias { arity: 1 })],
        };
        let mut record = ProgramExportsRecord {
            namespaces: vec![namespace()],
            entry: None,
        };
        match corruption {
            0 => record.namespaces.push(namespace()),
            1 => record.namespaces[0].functions.push(("f".into(), reference)),
            2 => record.namespaces[0].modules = vec![("same".into(), root.clone()); 2],
            3 => {
                record.entry = Some(bincode::deserialize(&u32::MAX.to_le_bytes()).unwrap());
            }
            4 => record.namespaces[0]
                .types
                .push(("T".into(), TypeExportRecord::OpenAlias { arity: 2 })),
            5 => record.namespaces[0]
                .modules
                .push(("T".into(), root.clone())),
            6 => {
                record.namespaces[0].types[0].1 = TypeExportRecord::Declaration(
                    bincode::deserialize(&u32::MAX.to_le_bytes()).unwrap(),
                )
            }
            7 => record.namespaces[0].types[0].0 = "invalid::leaf".into(),
            // Both names are valid aliases. Only the ordering is wrong.
            8 => record.namespaces[0]
                .functions
                .push(("alias".into(), reference)),
            _ => unreachable!(),
        }
        let bytes = bincode::serialize(&record).unwrap();
        let decoded: ProgramExportsRecord = bincode::deserialize(&bytes).unwrap();
        assert!(
            decoded.decode(&decoding, &Default::default()).is_err(),
            "corruption {corruption}"
        );
    }
    // Reject an oversized namespace sequence before reading/allocating its elements.
    let error = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .deserialize::<ProgramExportsRecord>(&((MAX_EXPORT_RECORDS + 1) as u64).to_le_bytes())
        .err()
        .unwrap();
    assert!(error.to_string().contains("export record"), "{error}");
}

fn graph(root: &ModuleIdentity, export: TypeExport) -> ProgramExports {
    ProgramExports {
        namespaces: BTreeMap::from([(
            root.clone(),
            ExportNamespace {
                types: BTreeMap::from([("T".into(), export)]),
                ..Default::default()
            },
        )]),
        entry: None,
    }
}

fn nominal(declaration: DefinitionId) -> NominalTy {
    NominalTy {
        declaration,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    }
}

fn references(exports: &ProgramExports) -> HashSet<DefinitionId> {
    let mut ids = HashSet::new();
    exports
        .visit_definition_ids(
            &mut |id| {
                ids.insert(id.clone());
                Ok(())
            },
            &Default::default(),
        )
        .unwrap();
    ids
}

fn encoded(exports: &ProgramExports) -> (DefinitionEncoding, Vec<u8>) {
    let encoding = PortableDefinitionTable::encode(&references(exports)).unwrap();
    let record = ProgramExportsRecord::encode(exports, &encoding, &Default::default()).unwrap();
    (encoding, bincode::serialize(&record).unwrap())
}

#[test]
fn type_exports_round_trip_and_encode_canonically() {
    let root = ModuleIdentity::single_file("exports");
    let module = DefinitionId::root(root.clone()).unwrap();
    let cell = module.child(DefinitionKind::Struct, "Cell", 0).unwrap();
    let interface = module.child(DefinitionKind::Trait, "View", 0).unwrap();
    let first = interface
        .child(DefinitionKind::AssociatedType, "A", 0)
        .unwrap();
    let second = interface
        .child(DefinitionKind::AssociatedType, "Z", 0)
        .unwrap();
    let native = module
        .child(DefinitionKind::NativeType, "Native", 0)
        .unwrap();
    let host = module.child(DefinitionKind::HostType, "Handle", 0).unwrap();
    let function = module.child(DefinitionKind::Function, "f", 0).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let mut exports = graph(
        &root,
        TypeExport::Closed(Ty::interface(NominalTy {
            declaration: interface.clone(),
            arguments: vec![Ty::structure(NominalTy {
                declaration: cell.clone(),
                arguments: vec![int.clone()],
                associated_types: BTreeMap::new(),
            })],
            associated_types: BTreeMap::from([
                (first.clone(), int),
                (second.clone(), Ty::native_object(nominal(native.clone()))),
            ]),
        })),
    );
    let namespace = exports.namespaces.get_mut(&root).unwrap();
    namespace
        .types
        .insert("Cell".into(), TypeExport::Declaration(cell.clone()));
    namespace
        .types
        .insert("Handle".into(), TypeExport::Closed(Ty::host(host.clone())));
    namespace.types.insert(
        "Open".into(),
        TypeExport::OpenAlias {
            arity: MAX_NESTED_RECORDS as u32,
        },
    );
    // Function names are independent of type/module names, including cyclic aliases.
    namespace.functions.insert("T".into(), function.clone());
    namespace.functions.insert("again".into(), function.clone());
    namespace.modules.insert("again".into(), root.clone());
    assert_eq!(
        references(&exports),
        HashSet::from([
            cell,
            interface,
            first,
            second,
            native,
            host,
            function.clone()
        ])
    );
    assert_eq!(exports.function(&root, "again::T"), Some(function));
    exports
        .validate(&root, &Default::default(), |_, _| true, |_| true)
        .unwrap();
    let (encoding, bytes) = encoded(&exports);
    let decoding = encoding.table.clone().decode().unwrap();
    let decoded = bincode::deserialize::<ProgramExportsRecord>(&bytes)
        .unwrap()
        .decode(&decoding, &Default::default())
        .unwrap();
    let (decoded_encoding, decoded_bytes) = encoded(&decoded);
    assert_eq!(encoding.table, decoded_encoding.table);
    assert_eq!(bytes, decoded_bytes);

    let cancel = CancellationToken::default();
    let empty_decoding = PortableDefinitionTable::encode([])
        .unwrap()
        .table
        .decode()
        .unwrap();
    let nested_reference = TypeExportRecord::encode(
        exports.namespaces[&root].types.get("T").unwrap(),
        &encoding,
        &cancel,
    )
    .unwrap();
    assert!(matches!(
        nested_reference.decode(&empty_decoding, &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    ));
}

#[test]
fn type_leaf_validation_precedes_backend_authority() {
    let root = ModuleIdentity::single_file("exports");
    let module = DefinitionId::root(root.clone()).unwrap();
    let cell = module.child(DefinitionKind::Struct, "Cell", 0).unwrap();
    let interface = module.child(DefinitionKind::Trait, "View", 0).unwrap();
    let member = interface
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let ownerless_member = module
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let function = module.child(DefinitionKind::Function, "f", 0).unwrap();
    let duplicate = module.child(DefinitionKind::Struct, "Cell", 1).unwrap();
    let nested = cell.child(DefinitionKind::Struct, "Nested", 0).unwrap();
    let invalid = [
        TypeExport::Declaration(function),
        TypeExport::Declaration(module.clone()),
        TypeExport::Declaration(duplicate),
        TypeExport::Declaration(nested),
        TypeExport::Declaration(member.clone()),
        TypeExport::Declaration(ownerless_member),
        TypeExport::OpenAlias { arity: 0 },
        TypeExport::OpenAlias {
            arity: MAX_NESTED_RECORDS as u32 + 1,
        },
        TypeExport::Closed(Ty::tuple(vec![Ty::parameter(GenericParam {
            owner: (&cell).into(),
            position: 0,
        })])),
        TypeExport::Closed(Ty::self_type(interface.clone())),
        TypeExport::Closed(Ty::new(TyKind::Projection {
            receiver: Box::new(Ty::structure(nominal(cell.clone()))),
            interface: Box::new(nominal(interface.clone())),
            member: member.clone(),
            arguments: vec![],
        })),
        TypeExport::Closed(Ty::enumeration(nominal(cell.clone()))),
        TypeExport::Closed(Ty::host(cell.clone())),
        TypeExport::Closed(Ty::interface(NominalTy {
            declaration: interface,
            arguments: vec![],
            associated_types: BTreeMap::from([(cell.clone(), Ty::builtin(BuiltinType::I32))]),
        })),
        TypeExport::Closed(Ty::structure(NominalTy {
            declaration: cell.clone(),
            arguments: vec![],
            associated_types: BTreeMap::from([(member, Ty::builtin(BuiltinType::I32))]),
        })),
    ];
    for export in invalid {
        let exports = graph(&root, export);
        assert!(
            exports
                .validate(
                    &root,
                    &Default::default(),
                    |_, _| panic!("no functions"),
                    |_| panic!("invalid leaf reached authority callback")
                )
                .is_err()
        );
    }

    for kind in [
        DefinitionKind::Struct,
        DefinitionKind::Enum,
        DefinitionKind::Trait,
        DefinitionKind::NativeType,
        DefinitionKind::HostType,
    ] {
        let id = module.child(kind, "Public", 0).unwrap();
        let export = TypeExport::Declaration(id);
        let exports = graph(&root, export.clone());
        let mut seen = vec![];
        exports
            .validate(
                &root,
                &Default::default(),
                |_, _| false,
                |leaf| {
                    seen.push(leaf.clone());
                    true
                },
            )
            .unwrap();
        assert_eq!(seen, vec![export]);
        assert_eq!(
            exports.validate(&root, &Default::default(), |_, _| true, |_| false),
            Err(DefinitionReferenceError::InvalidContract)
        );
    }
    for export in [
        TypeExport::Closed(Ty::structure(nominal(cell))),
        TypeExport::Closed(Ty::builtin(BuiltinType::I32)),
        TypeExport::OpenAlias { arity: 1 },
    ] {
        let exports = graph(&root, export.clone());
        exports
            .validate(
                &root,
                &Default::default(),
                |_, _| false,
                |leaf| leaf == &export,
            )
            .unwrap();
        assert_eq!(
            exports.validate(&root, &Default::default(), |_, _| true, |_| false),
            Err(DefinitionReferenceError::InvalidContract)
        );
    }
}

#[test]
fn type_export_wire_bounds_and_cancellation() {
    let root = ModuleIdentity::single_file("exports");
    let encoding = PortableDefinitionTable::encode([]).unwrap();
    let decoding = encoding.table.clone().decode().unwrap();
    for arity in [0, MAX_NESTED_RECORDS as u32 + 1, u32::MAX] {
        let record = ProgramExportsRecord {
            namespaces: vec![NamespaceRecord {
                identity: root.clone(),
                modules: vec![],
                functions: vec![],
                types: vec![("T".into(), TypeExportRecord::OpenAlias { arity })],
            }],
            entry: None,
        };
        assert_eq!(
            record.decode(&decoding, &Default::default()),
            Err(DefinitionReferenceError::InvalidContract)
        );
    }
    assert!(bincode::deserialize::<TypeExportRecord>(&3u32.to_le_bytes()).is_err());
    let mut oversized_type = 1u32.to_le_bytes().to_vec(); // Closed tag followed by flat node count.
    oversized_type.extend_from_slice(&((MAX_NESTED_RECORDS + 1) as u64).to_le_bytes());
    let error = bincode::deserialize::<TypeExportRecord>(&oversized_type)
        .err()
        .unwrap();
    assert!(error.to_string().contains("nested declaration"), "{error}");

    let mut too_deep = Ty::builtin(BuiltinType::I32);
    for _ in 0..MAX_TYPE_DEPTH {
        too_deep = Ty::array(Box::new(too_deep));
    }
    for ty in [
        too_deep,
        Ty::tuple(vec![Ty::builtin(BuiltinType::I32); MAX_TYPE_NODES]),
    ] {
        let exports = graph(&root, TypeExport::Closed(ty));
        assert!(matches!(
            ProgramExportsRecord::encode(&exports, &encoding, &Default::default()),
            Err(DefinitionReferenceError::LimitExceeded)
        ));
        assert_eq!(
            exports.visit_definition_ids(&mut |_| Ok(()), &Default::default()),
            Err(DefinitionReferenceError::LimitExceeded)
        );
    }

    let mut exports = graph(&root, TypeExport::OpenAlias { arity: 1 });
    exports.namespaces.get_mut(&root).unwrap().types = (0..MAX_EXPORT_RECORDS)
        .map(|index| (format!("T{index}"), TypeExport::OpenAlias { arity: 1 }))
        .collect();
    assert!(matches!(
        ProgramExportsRecord::encode(&exports, &encoding, &Default::default()),
        Err(DefinitionReferenceError::LimitExceeded)
    ));
    let record = ProgramExportsRecord {
        namespaces: vec![NamespaceRecord {
            identity: root.clone(),
            modules: vec![],
            functions: vec![],
            types: (0..MAX_EXPORT_RECORDS)
                .map(|index| {
                    (
                        format!("T{index}"),
                        TypeExportRecord::OpenAlias { arity: 1 },
                    )
                })
                .collect(),
        }],
        entry: None,
    };
    assert_eq!(
        record.decode(&decoding, &Default::default()),
        Err(DefinitionReferenceError::LimitExceeded)
    );

    let exports = graph(&root, TypeExport::Closed(Ty::builtin(BuiltinType::I32)));
    let record = ProgramExportsRecord::encode(&exports, &encoding, &Default::default()).unwrap();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        exports.validate(&root, &cancel, |_, _| true, |_| true),
        Err(DefinitionReferenceError::Cancelled)
    );
    assert_eq!(
        exports.visit_definition_ids(&mut |_| Ok(()), &cancel),
        Err(DefinitionReferenceError::Cancelled)
    );
    assert!(matches!(
        ProgramExportsRecord::encode(&exports, &encoding, &cancel),
        Err(DefinitionReferenceError::Cancelled)
    ));
    assert_eq!(
        record.decode(&decoding, &cancel),
        Err(DefinitionReferenceError::Cancelled)
    );
}
