use crate::declarations::{
    AssociatedConstDef, ConstDef, FieldDef, TypeDeclaration, TypeDef,
    callable::CallableImplementation, native::NativeStorageLayout, verify::type_definition_valid,
};
use crate::exec_types::identity::last_segment;
use crate::exec_types::named::correspondence::DeclarationCorrespondence;
use crate::exec_types::verify::*;
use kagari_base::identity::definition::DefinitionId;
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::{Protocol, conversion::ConversionAdapter},
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
        matching::{ImplementationPattern, projection_output},
    },
};

use std::slice;

fn owner(module: &ModuleIdentity, kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(module.clone()).unwrap();
    root.child(kind, name, 0).unwrap()
}

#[test]
fn tuple_table_requires_its_own_binder_and_derives_the_authored_wrapper_member() {
    let module = ModuleIdentity::single_file("tuple-bridge.kgr");
    let declaration = owner(&module, DefinitionKind::Impl, "");
    let interface = NominalTy {
        declaration: Protocol::Hash.definition(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let member = interface
        .declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    let tuple = TupleBinder {
        module: module.clone(),
        protocol: TupleProtocol::Hash,
        arity: 1,
        role: TupleBinderRole::Table,
    };
    let table = |owner| {
        let param = GenericParam { owner, position: 0 };
        let receiver = Ty::tuple(vec![param.as_type()]);
        InterfaceTable {
            method_origins: vec![],
            associated_type_families: vec![],
            associated_consts: vec![],
            key: InterfaceTableKey::SharedTuple {
                module: module.clone(),
                protocol: TupleProtocol::Hash,
                arity: 1.try_into().unwrap(),
            },
            name: "tuple Hash bridge".into(),
            generic_params: vec![param.clone()],
            bounds: vec![GenericBound {
                ty: param.as_type(),
                constraints: vec![interface.clone()],
            }],
            trait_type: Ty::interface(interface.clone()),
            for_type: receiver.clone(),
            methods: vec![FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Script,
                signature: FnSignatureCore {
                    name: "hash".into(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: vec![Param {
                        name: "self".into(),
                        mutable: false,
                        ty: receiver,
                    }],
                    return_type: Ty::builtin(BuiltinType::I64),
                },
            }],
        }
    };
    let cancel = CancellationToken::default();
    let validate_table = |table: &InterfaceTable| {
        validate(
            &[PublicItem::InterfaceTable(Box::new(table.clone()))],
            &module,
            &cancel,
        )
    };
    let canonical = table(BinderOwner::Tuple(Box::new(tuple.clone())));
    assert_eq!(validate_table(&canonical), Ok(()));
    let mut wrong_key = canonical.clone();
    wrong_key.key = InterfaceTableKey::SharedTuple {
        module: module.clone(),
        protocol: TupleProtocol::Hash,
        arity: 2.try_into().unwrap(),
    };
    assert!(wrong_key.key.valid());
    assert_eq!(
        validate_table(&wrong_key),
        Err(LayoutValidationError::Invalid)
    );
    let wrapper = BinderOwner::Tuple(Box::new(TupleBinder {
        role: TupleBinderRole::Wrapper(member.clone()),
        ..tuple
    }));
    assert_eq!(canonical.wrapper_binder(&member), Some(wrapper.clone()));
    let legacy_method = declaration
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    assert_eq!(canonical.wrapper_binder(&legacy_method), None);

    // Both forgeries keep the receiver, bound and method types in scope.
    for wrong in [BinderOwner::from(&declaration), wrapper.clone()] {
        let forged = table(wrong);
        assert_eq!(validate_table(&forged), Err(LayoutValidationError::Invalid));
        assert_eq!(forged.wrapper_binder(&member), None);
    }

    let element = Ty::builtin(BuiltinType::I32);
    let applied = canonical
        .instantiate(slice::from_ref(&element), &[])
        .unwrap();
    let receiver = Ty::tuple(vec![element.clone()]);
    assert_eq!(applied.for_type, receiver);
    assert_eq!(applied.methods[0].signature.params[0].ty, receiver);
    assert_eq!(applied.bounds[0].ty, element);
    assert_eq!(applied.wrapper_binder(&member), None);

    let wrapper_param = GenericParam {
        owner: wrapper,
        position: 0,
    };
    assert_eq!(
        DeclarationCorrespondence::default()
            .import(&wrapper_param, [], &cancel)
            .unwrap(),
        wrapper_param
    );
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
            associated_type_families: vec![],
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
        validate(&[PublicItem::Type(definition.clone())], &module, &cancel),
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
        validate(&[PublicItem::Type(definition.clone())], &module, &cancel),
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
    let mut declared = FnDecl {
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
        associated_type_families: Vec::new(),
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
    let original_param = implemented.signature.params[0].ty.clone();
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
    implemented.signature.params[0].ty = original_param;
    declared.signature.bounds.push(GenericBound {
        ty: Ty::parameter(GenericParam {
            owner: (&trait_method).into(),
            position: 0,
        }),
        constraints: vec![NominalTy {
            declaration: owner(&module, DefinitionKind::Trait, "Key"),
            arguments: vec![],
            associated_types: Default::default(),
        }],
    });
    implemented.signature.bounds.push(GenericBound {
        ty: Ty::parameter(GenericParam {
            owner: (&impl_method).into(),
            position: 0,
        }),
        constraints: declared.signature.bounds[0].constraints.clone(),
    });
    assert!(same_method_contract(
        &declared,
        &implemented,
        &trait_instance,
        &make_table(),
        &cancel
    ));
    implemented.signature.bounds[0].constraints.clear();
    assert!(!same_method_contract(
        &declared,
        &implemented,
        &trait_instance,
        &make_table(),
        &cancel
    ));
    let marker = owner(&module, DefinitionKind::Trait, "Marker");
    let applied = |parameter_owner: DefinitionId| NominalTy {
        associated_types: Default::default(),
        declaration: marker.clone(),
        arguments: vec![Ty::array(Box::new(Ty::parameter(GenericParam {
            owner: parameter_owner.into(),
            position: 0,
        })))],
    };
    declared.signature.bounds[0].constraints = vec![applied(trait_method)];
    implemented.signature.bounds[0].constraints = vec![applied(impl_method)];
    assert!(same_method_contract(
        &declared,
        &implemented,
        &trait_instance,
        &make_table(),
        &cancel
    ));
    let instance = &mut implemented.signature.bounds[0].constraints[0];
    instance.arguments[0] = Ty::array(Box::new(Ty::builtin(BuiltinType::Bool)));
    assert!(!same_method_contract(
        &declared,
        &implemented,
        &trait_instance,
        &make_table(),
        &cancel
    ));
}

#[test]
fn dependency_projection_deferral_requires_a_successful_linked_comparison() {
    let module = ModuleIdentity::single_file("caller.kgr");
    let interface_id = owner(&module, DefinitionKind::Trait, "Read");
    let dependency_id = owner(
        &ModuleIdentity::single_file("dependency.kgr"),
        DefinitionKind::Trait,
        "Value",
    );
    let member = dependency_id
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let receiver = Ty::builtin(BuiltinType::I32);
    let dependency_view = NominalTy {
        declaration: dependency_id,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let output = interface_id
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    let view = NominalTy {
        declaration: interface_id.clone(),
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let declared = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Required,
        signature: FnSignatureCore {
            name: "read".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::new(TyKind::Projection {
                receiver: Box::new(Ty::self_type(interface_id)),
                interface: Box::new(view.clone()),
                member: output.clone(),
                arguments: vec![],
            }),
        },
    };
    let implemented = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Script,
        signature: FnSignatureCore {
            return_type: Ty::builtin(BuiltinType::Bool),
            ..declared.signature.clone()
        },
    };
    // Read::Output is the dependency's Item, not a concrete type until linking.
    let view = NominalTy {
        associated_types: [(
            output.clone(),
            Ty::new(TyKind::Projection {
                receiver: Box::new(receiver.clone()),
                interface: Box::new(dependency_view.clone()),
                member: member.clone(),
                arguments: vec![],
            }),
        )]
        .into(),
        ..view
    };
    let table = InterfaceTable {
        method_origins: Vec::new(),
        name: "Read".into(),
        key: owner(&module, DefinitionKind::Impl, "").into(),
        generic_params: vec![],
        bounds: vec![],
        for_type: receiver.clone(),
        trait_type: Ty::interface(view.clone()),
        associated_consts: vec![],
        associated_type_families: vec![],
        methods: vec![],
    };
    let dependency = InterfaceTable {
        method_origins: Vec::new(),
        trait_type: Ty::interface(NominalTy {
            associated_types: [(member, receiver.clone())].into(),
            ..dependency_view
        }),
        ..table.clone()
    };
    let cancel = CancellationToken::default();
    assert!(same_method_contract(
        &declared,
        &implemented,
        &view,
        &table,
        &cancel
    ));
    let normalize = |ty: &Ty| {
        normalize_projections(
            ty,
            &|interface, receiver, member, arguments| {
                projection_output(
                    ImplementationPattern {
                        parameters: &dependency.generic_params,
                        receiver: &dependency.for_type,
                        interface: match dependency.trait_type.kind() {
                            TyKind::Trait(interface) => interface,
                            _ => unreachable!(),
                        },
                    },
                    &dependency.associated_type_families,
                    interface,
                    receiver,
                    member,
                    arguments,
                    &cancel,
                )
            },
            &cancel,
        )
    };
    let contract = TraitDef {
        name: "Read".into(),
        methods: vec![declared],
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![AssociatedTypeDef {
            declaration: output.clone(),
            generic_params: vec![],
            bounds: vec![],
            parameter_bounds: vec![],
        }],
        associated_consts: vec![],
        conversion_adapter: None,
    };
    let mut table = table;
    table.methods.push(implemented);
    let linked = |table: &InterfaceTable, contract: &TraitDef| {
        interface_methods_match(table, contract, &normalize, &cancel)
    };
    assert!(!linked(&table, &contract));
    // The declaration cannot make a bool method agree with an i32 output by
    // claiming `Read<Output = bool>` in its own return projection.
    let mut forged = contract.clone();
    let TyKind::Projection {
        mut interface,
        receiver: projected,
        member,
        arguments,
    } = forged.methods[0].signature.return_type.clone().into_kind()
    else {
        unreachable!()
    };
    interface
        .associated_types
        .insert(output, Ty::builtin(BuiltinType::Bool));
    forged.methods[0].signature.return_type = Ty::new(TyKind::Projection {
        interface,
        receiver: projected,
        member,
        arguments,
    });
    assert!(!linked(&table, &forged));
    table.methods[0].signature.return_type = receiver;
    assert!(linked(&table, &contract));
    cancel.cancel();
    assert!(!linked(&table, &contract));
}
