use super::*;
use crate::declarations::{
    ConstDef, FieldDef, FnDecl, TypeDef, TypeDefKind, callable::CallableImplementation,
    native::NativeStorageLayout,
};
use crate::exec_types::type_contract;
use crate::slots::SemanticSlots;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind, substitution::MAX_TYPE_NODES},
    visibility::Visibility,
};

fn declaration() -> (DefinitionId, TraitDef) {
    let root = DefinitionId::root(ModuleIdentity::single_file("contracts.kgr")).unwrap();
    let id = root.child(DefinitionKind::Trait, "Read", 0).unwrap();
    let member = id.child(DefinitionKind::AssociatedType, "Item", 0).unwrap();
    let record = TraitDef {
        conversion_adapter: None,
        name: "Read".into(),
        generic_params: vec![GenericParam {
            owner: (&id).into(),
            position: 0,
        }],
        associated_types: vec![AssociatedTypeDef {
            declaration: member,
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: vec![],
        }],
        associated_consts: vec![],
        supertraits: vec![],
        bounds: vec![],
        methods: vec![],
    };
    (id, record)
}

#[test]
fn linked_trait_arity_and_members_come_from_the_exact_owner() {
    let (id, record) = declaration();
    let cancel = CancellationToken::default();
    let check = ApplicationValidator::new(
        &cancel,
        None,
        |key| (key == &id).then_some(&record),
        |_| None,
    );
    let mut applied = NominalTy {
        declaration: id.clone(),
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    assert_eq!(check.trait_application(&applied), Ok(()));
    applied.arguments.clear();
    assert_eq!(
        check.trait_application(&applied),
        Err(TypeTransformError::InvalidContract)
    );
    applied.arguments.push(Ty::builtin(BuiltinType::I32));
    applied.associated_types.insert(
        id.child(DefinitionKind::AssociatedType, "Unknown", 0)
            .unwrap(),
        Ty::builtin(BuiltinType::Bool),
    );
    assert_eq!(
        check.trait_application(&applied),
        Err(TypeTransformError::InvalidContract)
    );
    applied.associated_types.clear();
    applied.declaration = id
        .parent()
        .unwrap()
        .child(DefinitionKind::Trait, "Read", 1)
        .unwrap();
    assert_eq!(
        check.trait_application(&applied),
        Err(TypeTransformError::InvalidContract)
    );
    applied.declaration = id.clone();
    cancel.cancel();
    assert_eq!(
        check.trait_application(&applied),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn projections_check_trait_arguments_member_identity_and_family_arity() {
    let (id, mut record) = declaration();
    let member = record.associated_types[0].declaration.clone();
    record.associated_types[0]
        .generic_params
        .push(GenericParam {
            owner: (&member).into(),
            position: 0,
        });
    let cancel = CancellationToken::default();
    let check = ApplicationValidator::new(
        &cancel,
        None,
        |key| (key == &id).then_some(&record),
        |_| None,
    );
    let interface = NominalTy {
        declaration: id.clone(),
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    let projection = |interface: NominalTy, member, arguments| {
        Ty::new(TyKind::Projection {
            receiver: Box::new(Ty::self_type(id.clone())),
            interface: Box::new(interface),
            member,
            arguments,
        })
    };
    assert_eq!(
        check.validate_type(&projection(
            interface.clone(),
            member.clone(),
            vec![Ty::builtin(BuiltinType::Bool)]
        )),
        Ok(())
    );
    assert_eq!(
        check.validate_type(&projection(interface.clone(), member.clone(), vec![])),
        Err(TypeTransformError::InvalidContract)
    );
    assert_eq!(
        check.validate_type(&projection(
            interface.clone(),
            id.child(DefinitionKind::AssociatedType, "Unknown", 0)
                .unwrap(),
            vec![]
        )),
        Err(TypeTransformError::InvalidContract)
    );
    let mut invalid = interface;
    invalid
        .associated_types
        .insert(member, Ty::builtin(BuiltinType::Bool));
    assert_eq!(
        check.trait_application(&invalid),
        Err(TypeTransformError::InvalidContract)
    );
}

#[test]
fn unused_declarations_and_semantic_slots_cannot_hide_unknown_traits() {
    let (id, _) = declaration();
    let cancel = CancellationToken::default();
    let check = ApplicationValidator::new(&cancel, None, |_| None, |_| None);
    let module = id.module().clone();
    let unknown = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(Ty::tuple(vec![Ty::interface(NominalTy {
            declaration: id,
            arguments: vec![],
            associated_types: Default::default(),
        })])),
    });
    let items = [
        PublicItem::Const(ConstDef {
            name: "hidden".into(),
            ty: unknown.clone(),
            value: String::new(),
        }),
        PublicItem::Function(FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: "unused".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: unknown.clone(),
            },
        }),
        PublicItem::Type(TypeDef {
            name: "Unused".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields: vec![FieldDef {
                host_policy: None,
                visibility: Visibility::Public,
                name: "hidden".into(),
                ty: unknown.clone(),
                mutable: false,
            }],
        }),
    ];
    for item in items {
        assert_eq!(
            validate_declarations(&check, &module, &[item], &[], &[], &[], &cancel),
            Err(TypeTransformError::InvalidContract)
        );
    }
    let slots = SemanticSlots {
        registers: [(3, unknown)].into(),
        ..Default::default()
    };
    assert_eq!(
        validate_slots(&check, &slots, &cancel),
        Err(TypeTransformError::InvalidContract)
    );
    assert_eq!(
        check.validate_type(&Ty::tuple(vec![
            Ty::builtin(BuiltinType::Bool);
            MAX_TYPE_NODES
        ])),
        Err(TypeTransformError::LimitExceeded)
    );
}

#[test]
fn native_storage_applications_require_the_actual_owner_and_declared_arity() {
    let module = ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap();
    let root = DefinitionId::root(module.clone()).unwrap();
    let id = root.child(DefinitionKind::NativeType, "Buffer", 0).unwrap();
    let record = TypeDef {
        name: "Buffer".into(),
        kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
        generic_params: vec![GenericParam {
            owner: (&id).into(),
            position: 0,
        }],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    let items = [PublicItem::Type(record)];
    let cancel = CancellationToken::default();
    let check = ApplicationValidator::new(
        &cancel,
        None,
        |_| None,
        |key| {
            type_contract(&module, &items, key)
                .map(|record| (record.kind, record.generic_params.len()))
        },
    );
    let mut instance = NominalTy {
        declaration: id.clone(),
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    assert_eq!(
        check.validate_type(&Ty::native_object(instance.clone())),
        Ok(())
    );
    instance.arguments.clear();
    assert_eq!(
        check.validate_type(&Ty::native_object(instance.clone())),
        Err(TypeTransformError::InvalidContract)
    );
    instance.arguments.push(Ty::builtin(BuiltinType::I32));
    instance.associated_types.insert(
        id.child(DefinitionKind::AssociatedType, "Item", 0).unwrap(),
        Ty::builtin(BuiltinType::I32),
    );
    assert_eq!(
        check.validate_type(&Ty::native_object(instance.clone())),
        Err(TypeTransformError::InvalidContract)
    );
    instance.associated_types.clear();
    instance.declaration = root.child(DefinitionKind::NativeType, "Buffer", 1).unwrap();
    let lookalike = Ty::native_object(instance);
    assert_eq!(
        check.validate_type(&lookalike),
        Err(TypeTransformError::InvalidContract)
    );
    // Even a matching layout and arity cannot authorize another owner.
    let spoofed = ApplicationValidator::new(
        &cancel,
        None,
        |_| None,
        |_| Some((TypeDefKind::NativeStorage(NativeStorageLayout::Opaque), 1)),
    );
    assert_eq!(
        spoofed.validate_type(&lookalike),
        Err(TypeTransformError::InvalidContract)
    );
}

#[test]
fn ordinary_enum_applications_require_a_declared_owner_and_exact_arity() {
    let id = binding::option_declaration().clone();
    let cancel = CancellationToken::default();
    let check = ApplicationValidator::new(
        &cancel,
        None,
        |_| None,
        |key| (key == &id).then_some((TypeDefKind::Enum, 1)),
    );
    let applied = |arguments| {
        Ty::enumeration(NominalTy {
            declaration: id.clone(),
            arguments,
            associated_types: Default::default(),
        })
    };
    assert!(
        check
            .validate_type(&applied(vec![Ty::builtin(BuiltinType::I32)]))
            .is_ok()
    );
    for arguments in [
        vec![],
        vec![
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool),
        ],
    ] {
        assert_eq!(
            check.validate_type(&applied(arguments)),
            Err(TypeTransformError::InvalidContract)
        );
    }
    let missing = ApplicationValidator::new(&cancel, None, |_| None, |_| None);
    assert_eq!(
        missing.validate_type(&applied(vec![Ty::builtin(BuiltinType::I32)])),
        Err(TypeTransformError::InvalidContract)
    );
    let wrong = ApplicationValidator::new(
        &cancel,
        None,
        |_| None,
        |key| (key == &id).then_some((TypeDefKind::Struct, 1)),
    );
    assert_eq!(
        wrong.validate_type(&applied(vec![Ty::builtin(BuiltinType::I32)])),
        Err(TypeTransformError::InvalidContract)
    );
}

#[test]
fn incompatible_traits_remain_static_contracts_but_cannot_hide_in_value_positions() {
    let (id, mut record) = declaration();
    record.generic_params.clear();
    record.associated_types.clear();
    id.child(DefinitionKind::Method, "read", 0).unwrap();
    record.methods.push(FnDecl {
        host_policy: None,
        implementation: CallableImplementation::Required,
        method_policy: Default::default(),
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                mutable: false,
                ty: Ty::self_type(id.clone()),
            }],
            return_type: Ty::self_type(id.clone()),
        },
    });
    let cancel = CancellationToken::default();
    let interface = Ty::interface(NominalTy {
        declaration: id.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    for compatible in [false, true] {
        if compatible {
            record.methods[0].signature.return_type = Ty::builtin(BuiltinType::I32);
        }
        let check = ApplicationValidator::new(
            &cancel,
            None,
            |key| (key == &id).then_some(&record),
            |_| None,
        );
        assert!(
            validate_declarations(
                &check,
                id.module(),
                &[PublicItem::Trait(record.clone())],
                &[],
                &[],
                &[],
                &cancel
            )
            .is_ok()
        );
        let nested = Ty::new(TyKind::Function {
            params: vec![Ty::array(Box::new(interface.clone()))],
            result: Box::new(Ty::builtin(BuiltinType::Unit)),
        });
        let slots = SemanticSlots {
            result: Some(nested.clone()),
            ..Default::default()
        };
        assert_eq!(validate_slots(&check, &slots, &cancel).is_ok(), compatible);
        let field = PublicItem::Type(TypeDef {
            name: "Unused".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields: vec![FieldDef {
                host_policy: None,
                name: "callback".into(),
                visibility: Visibility::Public,
                mutable: false,
                ty: nested,
            }],
        });
        assert_eq!(
            validate_declarations(&check, id.module(), &[field], &[], &[], &[], &cancel).is_ok(),
            compatible
        );
    }
}
