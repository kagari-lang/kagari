use crate::declarations::{
    AssociatedConstDef, ConstDef, FieldDef, TypeDeclaration, TypeDef,
    callable::CallableImplementation, native::NativeStorageLayout, verify::type_definition_valid,
};
use crate::exec_types::identity::last_segment;
use crate::exec_types::verify::*;
use kagari_base::identity::definition::DefinitionId;
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::{Protocol, conversion::ConversionAdapter},
    scalar::BuiltinType,
    ty::{GenericParam, Ty, TyKind},
};

fn owner(module: &ModuleIdentity, kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(module.clone()).unwrap();
    root.child(kind, name, 0).unwrap()
}

#[test]
fn closed_bridge_rejects_oversized_shared_receivers_before_comparison() {
    let module = ModuleIdentity::single_file("closed-bridge.kgr");
    let interface = NominalTy {
        declaration: Protocol::Eq.definition(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let receiver = |layers| {
        (0..layers).fold(Ty::builtin(BuiltinType::I32), |ty, _| {
            Ty::tuple(vec![ty.clone(), ty])
        })
    };
    let validate_table = |layers| {
        let table = InterfaceTable {
            key: InterfaceTableKey::intrinsic(module.clone(), receiver(layers), interface.clone()),
            name: "closed Eq bridge".into(),
            generic_params: vec![],
            bounds: vec![],
            method_origins: vec![],
            associated_consts: vec![],
            trait_type: Ty::interface(interface.clone()),
            for_type: receiver(layers),
            methods: vec![],
        };
        validate(
            &[PublicItem::InterfaceTable(Box::new(table))],
            &module,
            &CancellationToken::default(),
        )
        .map(drop)
    };
    assert_eq!(validate_table(1), Ok(()));
    assert_eq!(validate_table(26), Err(LayoutValidationError::Invalid));
}

#[test]
fn frontend_native_fields_do_not_authorize_executable_schemas() {
    let module = ModuleIdentity::single_file("native-fields.kgr");
    let declaration = owner(&module, DefinitionKind::NativeType, "Object");
    declaration
        .child(DefinitionKind::Field, "value", 0)
        .unwrap();
    let cancel = CancellationToken::default();
    let mut definition = TypeDef {
        name: "Object".into(),
        kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    assert_eq!(
        validate(&[PublicItem::Type(definition.clone())], &module, &cancel).map(drop),
        Ok(())
    );
    assert_eq!(
        private_types::validate(
            &[TypeDeclaration {
                declaration: declaration.clone(),
                definition: definition.clone()
            }],
            &[],
            &module,
            &[],
            &[],
            &cancel
        ),
        Ok(())
    );
    definition.fields.push(FieldDef {
        host_policy: None,
        visibility: Visibility::Public,
        name: "value".into(),
        ty: Ty::builtin(BuiltinType::I32),
        mutable: true,
    });
    assert!(
        type_definition_valid(&definition, &declaration, &cancel),
        "valid static interface must reach the executable gate"
    );
    assert_eq!(
        validate(&[PublicItem::Type(definition.clone())], &module, &cancel).map(drop),
        Err(LayoutValidationError::Invalid)
    );
    assert_eq!(
        private_types::validate(
            &[TypeDeclaration {
                declaration,
                definition
            }],
            &[],
            &module,
            &[],
            &[],
            &cancel
        ),
        Err(LayoutValidationError::Invalid)
    );
}

#[test]
fn character_public_and_associated_constants_validate_their_domain() {
    let module = ModuleIdentity::single_file("char-constants.kgr");
    let trait_id = owner(&module, DefinitionKind::Trait, "Marker");
    let member = trait_id.child(DefinitionKind::Const, "VALUE", 0).unwrap();
    let cancel = CancellationToken::default();
    for (ty, value, valid) in [
        (BuiltinType::Char, "const-v1:char:00000000", true),
        (BuiltinType::Char, "const-v1:char:0010ffff", true),
        (BuiltinType::Char, "const-v1:char:0000d800", false),
        (BuiltinType::Char, "const-v1:char:00110000", false),
        (BuiltinType::Char, "const-v1:char:100000061", false),
        (BuiltinType::Char, "const-v1:char:61", false),
        (BuiltinType::Char, "const-v1:i32:97", false),
        (BuiltinType::U32, "const-v1:char:00000061", false),
    ] {
        let constant = PublicItem::Const(ConstDef {
            name: "VALUE".into(),
            ty: Ty::builtin(ty),
            value: value.into(),
        });
        let interface = PublicItem::Trait(TraitDef {
            name: "Marker".into(),
            generic_params: vec![],
            bounds: vec![],
            supertraits: vec![],
            methods: vec![],
            associated_types: vec![],
            conversion_adapter: None,
            associated_consts: vec![AssociatedConstDef {
                declaration: member.clone(),
                ty: Ty::builtin(ty),
                default_value: Some(value.into()),
            }],
        });
        for item in [constant, interface] {
            assert_eq!(
                validate(&[item], &module, &cancel).is_ok(),
                valid,
                "{ty:?}: {value}"
            );
        }
    }
}

#[test]
fn conversion_adapters_validate_shapes_and_member_ownership() {
    let module = ModuleIdentity::single_file("adapter.kgr");
    let interface = owner(&module, DefinitionKind::Trait, "Convert");
    let method = interface
        .child(DefinitionKind::Method, "convert", 0)
        .unwrap();
    let error = interface
        .child(DefinitionKind::AssociatedType, "Error", 0)
        .unwrap();
    let result = owner(&module, DefinitionKind::Enum, "Outcome");
    let parameter = GenericParam {
        owner: (&interface).into(),
        position: 0,
    };
    let this = Ty::self_type(interface.clone());
    let failure = Ty::new(TyKind::Projection {
        receiver: Box::new(this.clone()),
        interface: Box::new(NominalTy {
            declaration: interface,
            arguments: vec![parameter.as_type()],
            associated_types: Default::default(),
        }),
        member: error.clone(),
        arguments: vec![],
    });
    let contract = TraitDef {
        name: "Convert".into(),
        methods: vec![FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Required,
            signature: FnSignatureCore {
                name: "convert".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![Param {
                    name: "value".into(),
                    mutable: false,
                    ty: parameter.as_type(),
                }],
                return_type: Ty::enumeration(NominalTy {
                    declaration: result.clone(),
                    arguments: vec![this, failure],
                    associated_types: Default::default(),
                }),
            },
        }],
        generic_params: vec![parameter],
        bounds: vec![],
        supertraits: vec![],
        associated_consts: vec![],
        associated_types: vec![AssociatedTypeDef {
            declaration: error.clone(),
            generic_params: vec![],
            bounds: vec![],
            parameter_bounds: vec![],
        }],
        conversion_adapter: Some(ConversionAdapter {
            method,
            error,
            result,
        }),
    };
    let cancel = CancellationToken::default();
    let valid = |contract: &TraitDef| {
        validate(&[PublicItem::Trait(contract.clone())], &module, &cancel).is_ok()
    };
    assert!(valid(&contract));
    let mut changed = contract.clone();
    changed.methods[0].signature.return_type = Ty::builtin(BuiltinType::Bool);
    assert!(!valid(&changed));
    changed = contract.clone();
    let method = &mut changed.conversion_adapter.as_mut().unwrap().method;
    let parent = method.parent().unwrap();
    *method = parent
        .child(DefinitionKind::Method, "undeclared", 0)
        .unwrap();
    assert!(!valid(&changed));
    changed = contract.clone();
    let method = &mut changed.conversion_adapter.as_mut().unwrap().method;
    let parent = method.parent().unwrap();
    let segment = last_segment(method).unwrap();
    *method = parent
        .child(DefinitionKind::Function, segment.name, segment.occurrence)
        .unwrap();
    assert!(!valid(&changed));
}

#[test]
fn requirements_are_not_executable_functions_or_forged_native_entries() {
    let module = ModuleIdentity::single_file("requirements.kgr");
    owner(&module, DefinitionKind::Function, "read");
    let cancel = CancellationToken::default();
    let mut function = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Required,
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::builtin(BuiltinType::I32),
        },
    };
    let valid = |function: &FnDecl| {
        validate(&[PublicItem::Function(function.clone())], &module, &cancel).is_ok()
    };
    assert!(!valid(&function));
    function.implementation = CallableImplementation::Script;
    assert!(valid(&function));
    function.implementation =
        CallableImplementation::Native(owner(&module, DefinitionKind::Trait, "forged"));
    assert!(!valid(&function));
}

#[test]
fn interface_method_contract_substitutes_self_and_method_binders_inside_containers() {
    let module = ModuleIdentity::single_file("interface.kgr");
    let trait_owner = owner(&module, DefinitionKind::Trait, "Read");
    let impl_owner = owner(&module, DefinitionKind::Impl, "");
    let trait_method = trait_owner
        .child(DefinitionKind::Method, "read", 0)
        .unwrap();
    let impl_method = impl_owner.child(DefinitionKind::Method, "read", 0).unwrap();
    let for_type = Ty::structure(NominalTy {
        associated_types: Default::default(),
        declaration: owner(&module, DefinitionKind::Struct, "Player"),
        arguments: Vec::new(),
    });
    let declared = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Required,
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![GenericParam {
                owner: (&trait_method).into(),
                position: 0,
            }],
            bounds: Vec::new(),
            params: vec![Param {
                name: "input".into(),
                ty: Ty::array(Box::new(Ty::tuple(vec![
                    Ty::self_type(trait_owner.clone()),
                    Ty::parameter(GenericParam {
                        owner: (&trait_method).into(),
                        position: 0,
                    }),
                ]))),
                mutable: false,
            }],
            return_type: Ty::builtin(BuiltinType::I32),
        },
    };
    let mut implemented = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Script,
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![GenericParam {
                owner: (&impl_method).into(),
                position: 0,
            }],
            bounds: Vec::new(),
            params: vec![Param {
                name: "renamed".into(),
                ty: Ty::array(Box::new(Ty::tuple(vec![
                    for_type.clone(),
                    Ty::parameter(GenericParam {
                        owner: (&impl_method).into(),
                        position: 0,
                    }),
                ]))),
                mutable: false,
            }],
            return_type: Ty::builtin(BuiltinType::I32),
        },
    };
    let cancel = CancellationToken::default();
    let trait_instance = NominalTy {
        declaration: trait_owner,
        arguments: Vec::new(),
        associated_types: Default::default(),
    };
    let make_table = || InterfaceTable {
        method_origins: Vec::new(),
        name: "Read".into(),
        associated_consts: Vec::new(),
        key: impl_owner.clone().into(),
        for_type: for_type.clone(),
        trait_type: Ty::interface(trait_instance.clone()),
        generic_params: Vec::new(),
        bounds: Vec::new(),
        methods: Vec::new(),
    };
    assert!(same_method_contract(
        &declared,
        &implemented,
        &trait_instance,
        &make_table(),
        &cancel
    ));
    implemented.signature.params[0].ty = Ty::array(Box::new(Ty::tuple(vec![
        for_type.clone(),
        Ty::builtin(BuiltinType::Bool),
    ])));
    assert!(!same_method_contract(
        &declared,
        &implemented,
        &trait_instance,
        &make_table(),
        &cancel
    ));
}
