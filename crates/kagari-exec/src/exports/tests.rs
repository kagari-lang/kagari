//! The compiler's namespace shape is validated before MIR grants any authority.

use super::*;
use kagari_types::{
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, TyKind,
        substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
    },
};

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

#[test]
fn namespace_traversal_includes_nested_references_and_cyclic_aliases() {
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
    let cell_value = module.child(DefinitionKind::Static, "Saved", 0).unwrap();
    namespace.data.insert("stored".into(), cell_value.clone());
    // Function names are independent of type/module names, including cyclic aliases.
    namespace.functions.insert("T".into(), function.clone());
    namespace.functions.insert("again".into(), function.clone());
    namespace.modules.insert("again".into(), root.clone());
    assert_eq!(
        references(&exports),
        HashSet::from([
            cell,
            cell_value,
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
    assert!(exports.function(&root, "stored").is_none());
    let namespace = exports.namespaces.get_mut(&root).unwrap();
    namespace.data.insert(
        "T".into(),
        module.child(DefinitionKind::Const, "Value", 0).unwrap(),
    );
    assert_eq!(
        exports.validate(&root, &Default::default(), |_, _| true, |_| true),
        Err(DefinitionReferenceError::InvalidContract)
    );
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
fn type_export_bounds_and_cancellation() {
    let root = ModuleIdentity::single_file("exports");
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
            exports.validate(&root, &Default::default(), |_, _| true, |_| true),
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
        exports.validate(&root, &Default::default(), |_, _| true, |_| true),
        Err(DefinitionReferenceError::LimitExceeded)
    ));
    let exports = graph(&root, TypeExport::Closed(Ty::builtin(BuiltinType::I32)));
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
}
