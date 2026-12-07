use super::*;
use crate::module::{InterfaceParentRecord, InterfaceTableRecord};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    exec_types::{InterfaceTable, InterfaceTableApplication},
    protocol_exec::primitive,
};
use kagari_types::{
    declaration::{AssociatedTypeDef, AssociatedTypeFamily},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn id(kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::single_file("linked.kgr")).unwrap();
    root.child(kind, name, 0).unwrap()
}

fn applied(name: &str) -> NominalTy {
    NominalTy {
        declaration: id(DefinitionKind::Trait, name),
        arguments: vec![],
        associated_types: Default::default(),
    }
}

fn record(name: &str) -> TraitDef {
    TraitDef {
        conversion_adapter: None,
        name: name.into(),
        generic_params: vec![],
        bounds: vec![],
        methods: vec![],
        associated_consts: vec![],
        associated_types: vec![],
        supertraits: vec![],
    }
}

fn table(name: &str, interface: NominalTy) -> InterfaceTable {
    InterfaceTable {
        method_origins: Vec::new(),
        key: id(DefinitionKind::Impl, name).into(),
        name: name.into(),
        generic_params: vec![],
        bounds: vec![],
        trait_type: Ty::interface(interface),
        for_type: Ty::builtin(BuiltinType::I32),
        methods: vec![],
        associated_consts: vec![],
        associated_type_families: vec![],
    }
}

fn module(items: Vec<PublicItem>) -> BytecodeModule {
    BytecodeModule {
        identity: ModuleIdentity::single_file("linked.kgr"),
        public_items: items,
        ..Default::default()
    }
}

fn with_hash_bounds(module: &BytecodeModule) -> bool {
    let protocol = BytecodeModule {
        identity: Protocol::Hash.module(),
        public_items: vec![PublicItem::Trait(record("Hash"))],
        ..Default::default()
    };
    let cancel = CancellationToken::default();
    let Ok(mut resources) = VerificationResources::new(vec![module, &protocol], &cancel) else {
        return false;
    };
    let Ok(scope) = resources.scope(&[0, 1], &cancel) else {
        return false;
    };
    verify_trait_bounds(0, None, &resources, &scope, &cancel).is_ok()
}

#[test]
fn linked_associated_bounds_reject_corrupted_outputs_and_missing_parent_implementations() {
    let mut declaration = record("Read");
    let mut interface = applied("Read");
    let member = interface
        .declaration
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    declaration.associated_types.push(AssociatedTypeDef {
        declaration: member.clone(),
        generic_params: vec![],
        parameter_bounds: vec![],
        bounds: vec![primitive::applied(Protocol::Hash, vec![]).unwrap()],
    });
    interface
        .associated_types
        .insert(member.clone(), Ty::builtin(BuiltinType::I32));
    let implementation = table("read", interface);
    let mut module = module(vec![
        PublicItem::Trait(declaration.clone()),
        PublicItem::InterfaceTable(Box::new(implementation.clone())),
    ]);
    assert!(with_hash_bounds(&module));
    let PublicItem::InterfaceTable(corrupt) = &mut module.public_items[1] else {
        unreachable!()
    };
    let mut kind = corrupt.trait_type.kind().clone();
    let TyKind::Trait(corrupt_interface) = &mut kind else {
        unreachable!()
    };
    corrupt_interface
        .associated_types
        .insert(member, Ty::builtin(BuiltinType::F32));
    corrupt.trait_type = Ty::new(kind);
    assert!(!with_hash_bounds(&module));
    declaration.supertraits.push(applied("Parent"));
    module.public_items = vec![
        PublicItem::Trait(declaration),
        PublicItem::Trait(record("Parent")),
        PublicItem::InterfaceTable(Box::new(implementation)),
    ];
    assert!(!with_hash_bounds(&module));
    let parent = applied("Parent");
    let linked = |name| InterfaceTableRecord {
        key: id(DefinitionKind::Impl, name).into(),
        arguments: vec![],
        methods: vec![],
        parents: vec![],
    };
    module
        .public_items
        .push(PublicItem::InterfaceTable(Box::new(table(
            "parent",
            parent.clone(),
        ))));
    module.interface_tables = vec![linked("read"), linked("parent")];
    assert!(!with_hash_bounds(&module));

    module.interface_tables[0]
        .parents
        .push(InterfaceParentRecord {
            interface: parent,
            implementation: InterfaceTableApplication {
                key: linked("parent").key,
                arguments: vec![],
            },
        });
    assert!(with_hash_bounds(&module));

    // A real table for the same receiver is not evidence for a different interface.
    module.interface_tables[0].parents[0].implementation.key = linked("read").key;
    assert!(!with_hash_bounds(&module));
}

#[test]
fn linked_family_bounds_use_declared_input_assumptions_and_check_unused_projections() {
    let interface = applied("Family");
    let member = interface
        .declaration
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let parameter = GenericParam {
        owner: (&member).into(),
        position: 0,
    };
    let hash = primitive::applied(Protocol::Hash, vec![]).unwrap();
    let mut declaration = record("Family");
    declaration.associated_types.push(AssociatedTypeDef {
        declaration: member.clone(),
        generic_params: vec![parameter.clone()],
        parameter_bounds: vec![GenericBound {
            ty: parameter.as_type(),
            constraints: vec![hash.clone()],
        }],
        bounds: vec![hash],
    });
    let mut implementation = table("family", interface.clone());
    let input = GenericParam {
        owner: implementation
            .key
            .authored()
            .unwrap()
            .child(DefinitionKind::AssociatedType, "Item", 0)
            .unwrap()
            .into(),
        position: 0,
    };
    implementation
        .associated_type_families
        .push(AssociatedTypeFamily {
            declaration: member.clone(),
            generic_params: vec![input.clone()],
            bounds: vec![],
            value: input.as_type(),
        });
    let mut module = module(vec![
        PublicItem::Trait(declaration),
        PublicItem::InterfaceTable(Box::new(implementation)),
    ]);
    assert!(with_hash_bounds(&module));
    let PublicItem::InterfaceTable(table) = &mut module.public_items[1] else {
        unreachable!()
    };
    table.associated_type_families[0].value = Ty::new(TyKind::Projection {
        receiver: Box::new(table.for_type.clone()),
        interface: Box::new(interface),
        member,
        arguments: vec![Ty::builtin(BuiltinType::F32)],
    });
    assert!(!with_hash_bounds(&module));
}
