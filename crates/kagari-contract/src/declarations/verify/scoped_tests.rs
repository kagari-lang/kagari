use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    module::{ImplDecl, ModuleDecl},
    names::ExportName,
    reference::ReferenceAccess,
    script::ScriptExpr,
    verify::{
        DeclarationValidationError, function_valid, scalar_const_valid, trait_valid,
        validate_native_declarations,
    },
};
use kagari_common::cancellation::CancellationToken;
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::{
        constructors::{NativeTypeConstructor, language_type},
        operation::NativeCallableRequirement,
    },
    names::NameNamespace,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
        substitution::{MAX_TYPE_NODES, TypeTransformError},
        validation::{Parameters, native_bounds_valid, types_in_scope},
    },
};

use std::slice;

fn interface(kind: DefinitionKind) -> DefinitionId {
    DefinitionId::root(ModuleIdentity::single_file("scope"))
        .unwrap()
        .child(kind, "Output", 0)
        .unwrap()
}

#[test]
fn canonical_character_constants_reject_numeric_aliases() {
    let character = Ty::Builtin(BuiltinType::Char);
    for scalar in [0, 0x7f, 0xd7ff, 0xe000, 0x1f642, 0x10ffff] {
        let value = format!("const-v1:char:{scalar:08x}");
        assert!(scalar_const_valid(&character, &value), "{value}");
        assert!(
            !scalar_const_valid(&Ty::Builtin(BuiltinType::U32), &value),
            "{value}"
        );
    }
}

#[test]
fn noncanonical_character_constants_are_rejected() {
    let character = Ty::Builtin(BuiltinType::Char);
    for value in [
        "const-v1:char:0000d800",
        "const-v1:char:0000dfff",
        "const-v1:char:00110000",
        "const-v1:char:100000061",
        "const-v1:char:61",
        "const-v1:char:0000006A",
        "const-v1:char:+0000061",
        "const-v1:i32:97",
    ] {
        assert!(!scalar_const_valid(&character, value), "{value}");
    }
}

#[test]
fn scoped_validation_preserves_kind_member_and_host_identity_rules() {
    let declaration = interface(DefinitionKind::Trait);
    let member = declaration
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let mut nominal = NominalTy {
        declaration: declaration.clone(),
        arguments: vec![],
        associated_types: [(member, Ty::Builtin(BuiltinType::I32))].into(),
    };
    let mut cases = vec![(Ty::Trait(nominal.clone()), true)];
    let (_, value) = nominal.associated_types.pop_first().unwrap();
    let wrong_member = declaration
        .child(DefinitionKind::AssociatedType, "Item", 1)
        .unwrap();
    nominal.associated_types.insert(wrong_member, value);
    cases.push((Ty::Trait(nominal), false));
    let root = DefinitionId::root(ModuleIdentity::single_file("game")).unwrap();
    let host = root.child(DefinitionKind::HostType, "Entity", 0).unwrap();
    cases.push((Ty::Host(host.clone()), true));
    let wrong_host = root.child(DefinitionKind::Struct, "Entity", 0).unwrap();
    cases.push((Ty::Host(wrong_host), false));
    let wrong_nominal = interface(DefinitionKind::Struct);
    cases.push((
        Ty::Trait(NominalTy {
            declaration: wrong_nominal,
            arguments: vec![],
            associated_types: Default::default(),
        }),
        false,
    ));
    for (ty, accepted) in cases {
        let cancel = Default::default();
        assert_eq!(types_in_scope([&ty], &[], &cancel), accepted);
    }
}

fn bare_nominal(declaration: DefinitionId) -> NominalTy {
    NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    }
}

#[test]
fn module_script_method_signatures_require_exact_nominal_kinds_without_source() {
    let external = ModuleIdentity::single_file("external");
    let root = DefinitionId::root(external).unwrap();
    let definition = |kind, name| root.child(kind, name, 0).unwrap();
    let plain = definition(DefinitionKind::Struct, "Point");
    let choice = definition(DefinitionKind::Enum, "Choice");
    let host = definition(DefinitionKind::HostType, "Point");
    let storage = definition(DefinitionKind::NativeType, "Storage");
    let interface = definition(DefinitionKind::Trait, "Container");
    let associated = interface
        .child(DefinitionKind::AssociatedType, "Element", 0)
        .unwrap();
    let string = NativeTypeConstructor::String;
    let range = NativeTypeConstructor::Range(RangeKind::Exclusive);
    let string_id = string.declaration();
    let range_id = range.declaration();
    let integer = Ty::Builtin(BuiltinType::I32);
    let range_value = Ty::Range(Box::new(integer.clone()), RangeKind::Exclusive);
    let wrap = |params| Ty::Function {
        params,
        result: Box::new(Ty::Builtin(BuiltinType::Unit)),
    };
    let mut module = ModuleDecl::new(ModuleIdentity::single_file("provider"));
    module.exports.extend([
        (ExportName::new(NameNamespace::Type, "Player"), host.clone()),
        (
            ExportName::new(NameNamespace::Type, "Buffer"),
            storage.clone(),
        ),
    ]);
    module.implementations.push(ImplDecl {
        for_type: integer,
        generic_params: vec![],
        bounds: vec![],
        trait_type: None,
        methods: vec![FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: "callback".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: wrap(vec![
                    Ty::Struct(bare_nominal(plain.clone())),
                    Ty::Enum(bare_nominal(choice)),
                    Ty::Trait(bare_nominal(interface.clone())),
                    Ty::Host(host.clone()),
                    Ty::NativeObject(bare_nominal(storage)),
                    Ty::Builtin(BuiltinType::String),
                    range_value,
                ]),
            },
        }],
    });
    assert_eq!(
        NativeTypeConstructor::from_definition(&string_id),
        Some(string)
    );
    assert_eq!(
        NativeTypeConstructor::from_definition(&range_id),
        Some(range)
    );
    assert!(language_type(
        &string_id,
        "kagari-alloc",
        "string",
        "String"
    ));
    // No foreign schema or active source module is necessary to check these references.
    let owner = module.identity.clone();
    let receiver_owner = |_: &Ty| Some(owner.clone());
    module.validate(&receiver_owner).unwrap();
    for invalid in [
        Ty::Struct(bare_nominal(host)),
        Ty::Enum(bare_nominal(plain.clone())),
        Ty::Trait(bare_nominal(plain.clone())),
        Ty::Host(plain),
        Ty::NativeObject(bare_nominal(associated)),
        Ty::NativeObject(bare_nominal(string_id)),
        Ty::NativeObject(NominalTy {
            arguments: vec![Ty::Builtin(BuiltinType::I32)],
            ..bare_nominal(range_id)
        }),
    ] {
        module.implementations[0].methods[0].signature.return_type = wrap(vec![invalid.clone()]);
        assert_eq!(
            module.validate(&receiver_owner).unwrap_err().0,
            "unsupported type in initial native API",
            "{invalid:?}"
        );
    }
}

#[test]
fn structured_extras_validate_nominal_types_in_both_native_and_script_routes() {
    let identity = ModuleIdentity::single_file("provider");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let native = root.child(DefinitionKind::Function, "provide", 0).unwrap();
    let script = root.child(DefinitionKind::Function, "wrap", 0).unwrap();
    let interface = root.child(DefinitionKind::Trait, "View", 0).unwrap();
    let member = interface
        .child(DefinitionKind::Method, "inspect", 0)
        .unwrap();
    let storage = root
        .child(DefinitionKind::NativeType, "Storage", 0)
        .unwrap();
    let string = NativeTypeConstructor::String.declaration();
    let concrete = Ty::NativeObject(bare_nominal(storage));
    let invalid = Ty::NativeObject(bare_nominal(string));
    let function = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(native.clone()),
        signature: FnSignatureCore {
            name: "provide".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::Trait(bare_nominal(interface.clone())),
        },
    };
    let mut declaration = NativeDeclaration {
        declaration: native.clone(),
        function: function.clone(),
        path_operation: None,
        concrete_result: Some(concrete.clone()),
        callable_requirements: vec![NativeCallableRequirement {
            receiver: concrete.clone(),
            interface: bare_nominal(interface.clone()),
            member,
            arguments: vec![concrete.clone()],
        }],
    };
    let cancel = Default::default();
    let validate = |item: &NativeDeclaration| {
        validate_native_declarations(slice::from_ref(item), &identity, &cancel)
    };
    assert_eq!(validate(&declaration), Ok(()));
    declaration.concrete_result = Some(invalid.clone());
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Invalid)
    );
    declaration.concrete_result = Some(concrete.clone());
    declaration.callable_requirements[0].arguments[0] = invalid.clone();
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Invalid)
    );

    let mut module = ModuleDecl::new(identity);
    module.functions.push(FnDecl {
        implementation: CallableImplementation::Script,
        signature: FnSignatureCore {
            name: "wrap".into(),
            ..function.signature
        },
        ..function
    });
    for (argument, accepted) in [(concrete, true), (invalid, false)] {
        module.script_bodies.insert(
            script.clone(),
            ScriptExpr::Call {
                callee: Box::new(ScriptExpr::Definition(native.clone())),
                type_arguments: vec![argument],
                arguments: vec![],
            },
        );
        let checked = module.validate_script_bodies(&cancel);
        if accepted {
            checked.unwrap();
        } else {
            assert!(
                checked
                    .unwrap_err()
                    .0
                    .starts_with("invalid structured Script body for wrap:")
            );
        }
    }
}

#[test]
fn canonical_type_order_covers_nested_nominals_and_binders() {
    let cancel = Default::default();
    let declaration = interface(DefinitionKind::Trait);
    let first = declaration
        .child(DefinitionKind::AssociatedType, "A", 0)
        .unwrap();
    let last = declaration
        .child(DefinitionKind::AssociatedType, "Z", 0)
        .unwrap();
    let i32_type = Ty::Builtin(BuiltinType::I32);
    let bool_type = Ty::Builtin(BuiltinType::Bool);
    let nominal = |a, z| NominalTy {
        declaration: declaration.clone(),
        arguments: vec![Ty::Array(Box::new(i32_type.clone()))],
        associated_types: [(first.clone(), a), (last.clone(), z)].into(),
    };
    let cases = vec![
        Ty::Trait(nominal(i32_type.clone(), bool_type.clone())),
        Ty::Trait(nominal(bool_type.clone(), i32_type.clone())),
        Ty::Parameter {
            owner: (&first).into(),
            position: 1,
        },
        Ty::Parameter {
            owner: (&last).into(),
            position: 0,
        },
        Ty::Function {
            params: vec![bool_type.clone()],
            result: Box::new(i32_type.clone()),
        },
        Ty::Function {
            params: vec![bool_type.clone(), i32_type.clone()],
            result: Box::new(bool_type.clone()),
        },
        Ty::Projection {
            arguments: vec![i32_type.clone()],
            receiver: Box::new(i32_type.clone()),
            interface: Box::new(nominal(bool_type.clone(), bool_type)),
            member: first.clone(),
        },
    ];
    let merged = GenericBound::normalize(
        cases.iter().rev().map(|ty| GenericBound {
            ty: ty.clone(),
            constraints: vec![],
        }),
        &cancel,
    )
    .unwrap();
    let mut order = cases.clone();
    order.sort_by_key(|ty| match ty {
        Ty::Projection { .. } => (0, 0),
        Ty::Parameter { owner, .. } => (1, u8::from(owner.authored() == Some(&last))),
        Ty::Function { params, .. } => (2, params.len() as u8),
        Ty::Trait(ty) => (3, u8::from(ty.associated_types[&first] == i32_type)),
        _ => unreachable!(),
    });
    assert_eq!(
        merged.into_iter().map(|bound| bound.ty).collect::<Vec<_>>(),
        order
    );
    let oversized = Ty::Tuple(vec![i32_type; MAX_TYPE_NODES]);
    assert_eq!(
        cases[0].canonical_cmp(&oversized, &cancel),
        Err(TypeTransformError::LimitExceeded)
    );
    cancel.cancel();
    assert_eq!(
        cases[0].canonical_cmp(&cases[0], &cancel),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn native_declarations_validate_scoped_binders_and_canonical_constraints() {
    let cancel = Default::default();
    let module = ModuleIdentity::single_file("scope");
    let root = DefinitionId::root(module.clone()).unwrap();
    // Construct in reverse spelling order; declaration validation requires [A, Z].
    let z = root.child(DefinitionKind::Trait, "Z", 0).unwrap();
    let a = root.child(DefinitionKind::Trait, "A", 0).unwrap();
    let function = root.child(DefinitionKind::Function, "consume", 0).unwrap();
    let argument = Ty::Parameter {
        owner: (&function).into(),
        position: 0,
    };
    let mut declaration = NativeDeclaration {
        path_operation: None,
        declaration: function.clone(),
        concrete_result: None,
        callable_requirements: vec![],
        function: FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Native(function.clone()),
            signature: FnSignatureCore {
                name: "consume".into(),
                generic_params: vec![GenericParam {
                    owner: (&function).into(),
                    position: 0,
                }],
                bounds: vec![GenericBound {
                    ty: argument.clone(),
                    constraints: [a.clone(), z]
                        .into_iter()
                        .map(|declaration| NominalTy {
                            declaration,
                            arguments: vec![],
                            associated_types: Default::default(),
                        })
                        .collect(),
                }],
                params: vec![],
                return_type: argument,
            },
        },
    };
    let validate = |declaration: &NativeDeclaration| {
        let result = validate_native_declarations(slice::from_ref(declaration), &module, &cancel);
        assert_eq!(
            function_valid(
                &declaration.function,
                &declaration.declaration,
                &Parameters::new(),
                None,
                &cancel,
            ),
            result.is_ok()
        );
        result
    };
    assert_eq!(validate(&declaration), Ok(()));
    let mut free = declaration.clone();
    free.function.signature.params.push(Param {
        name: "self".into(),
        ty: free.function.signature.return_type.clone(),
        mutable: false,
    });
    assert_eq!(validate(&free), Ok(()));
    free.function.method_policy.receiver_access = Some(ReferenceAccess::Shared);
    assert_eq!(validate(&free), Err(DeclarationValidationError::Invalid));
    declaration.function.signature.bounds[0]
        .constraints
        .reverse();
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Invalid)
    );
    let original = declaration.function.signature.bounds[0]
        .constraints
        .iter()
        .rev()
        .cloned()
        .collect::<Vec<_>>();
    declaration.function.signature.bounds = GenericBound::normalize(
        declaration
            .function
            .signature
            .bounds
            .iter()
            .chain(&declaration.function.signature.bounds)
            .cloned(),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        declaration.function.signature.bounds[0].constraints,
        original
    );
    assert_eq!(validate(&declaration), Ok(()));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        GenericBound::normalize(declaration.function.signature.bounds.clone(), &cancelled),
        Err(TypeTransformError::Cancelled)
    );
    let mut declarations = ModuleDecl::new(module.clone());
    declarations.functions.push(declaration.function.clone());
    assert_eq!(
        declarations.native_declarations().unwrap(),
        vec![declaration.clone()]
    );
    let mut wrong_owner = declaration.clone();
    wrong_owner.function.signature.generic_params[0].owner = a.into();
    assert_eq!(
        validate(&wrong_owner),
        Err(DeclarationValidationError::Invalid)
    );
    let mut generated = declaration.clone();
    generated.function.signature.generic_params[0].owner =
        BinderOwner::Tuple(Box::new(TupleBinder {
            module: module.clone(),
            protocol: TupleProtocol::PartialEq,
            arity: 1,
            role: TupleBinderRole::Helper,
        }));
    let parameter = generated.function.signature.generic_params[0].as_type();
    generated.function.signature.return_type = parameter.clone();
    generated.function.signature.bounds[0].ty = parameter;
    assert!(types_in_scope(
        [&generated.function.signature.return_type],
        &generated.function.signature.generic_params,
        &cancel
    ));
    assert!(native_bounds_valid(
        &generated.function.signature.bounds,
        &generated.function.signature.generic_params,
        &cancel
    ));
    assert_eq!(
        validate(&generated),
        Err(DeclarationValidationError::Invalid)
    );

    let mut wrong_name = declaration.clone();
    wrong_name.function.signature.name = "other".into();
    assert_eq!(
        validate(&wrong_name),
        Err(DeclarationValidationError::Invalid)
    );
    cancel.cancel();
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Cancelled)
    );
}

#[test]
fn trait_members_require_records_and_exact_parents() {
    let cancel = Default::default();
    let root = DefinitionId::root(ModuleIdentity::new("pkg", ["traits"]).unwrap()).unwrap();
    let owner = root.child(DefinitionKind::Trait, "Source", 0).unwrap();
    let output = owner
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    let contract = TraitDef {
        name: "Source".into(),
        associated_consts: vec![],
        associated_types: vec![AssociatedTypeDef {
            declaration: output.clone(),
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: vec![],
        }],
        supertraits: vec![],
        generic_params: vec![],
        bounds: vec![],
        methods: vec![FnDecl {
            host_policy: None,
            implementation: CallableImplementation::Required,
            method_policy: Default::default(),
            signature: FnSignatureCore {
                name: "read".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![],
                return_type: Ty::Projection {
                    receiver: Box::new(Ty::SelfType(owner.clone())),
                    interface: Box::new(NominalTy {
                        declaration: owner.clone(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    }),
                    member: output.clone(),
                    arguments: vec![],
                },
            },
        }],
        conversion_adapter: None,
    };
    assert!(trait_valid(&contract, &owner, &cancel));
    let mut module = ModuleDecl::new(owner.module().clone());
    module.traits.push(contract.clone());
    assert!(module.validate(&|_| None).is_ok());
    let binding = ModuleDecl::method_id(&module.implementation_id(0).unwrap(), "read").unwrap();
    module
        .implement_trait(
            &contract,
            ImplDecl {
                generic_params: vec![],
                bounds: vec![],
                trait_type: Some(NominalTy {
                    declaration: owner.clone(),
                    arguments: vec![],
                    associated_types: [(output, Ty::Builtin(BuiltinType::I32))].into(),
                }),
                for_type: Ty::Builtin(BuiltinType::I32),
                methods: vec![],
            },
            &[("read", binding.clone())],
        )
        .unwrap();
    assert_eq!(
        module.implementations[0].methods[0].signature.return_type,
        Ty::Builtin(BuiltinType::I32)
    );
    assert!(module.validate(&|_| None).is_ok());
    let declared = module.declared_definitions(&cancel).unwrap();
    assert!(declared.contains(&binding));
    assert!(
        declared.contains(
            &module
                .implementation_id(0)
                .unwrap()
                .child(DefinitionKind::AssociatedType, "Output", 0)
                .unwrap()
        )
    );
    let orphan = module
        .definition(DefinitionKind::Function, "unbacked")
        .unwrap();
    let mut missing = module.clone();
    missing.implementations[0].methods[0].implementation =
        CallableImplementation::Native(orphan.clone());
    assert!(
        !missing
            .declared_definitions(&cancel)
            .unwrap()
            .contains(&orphan)
    );
    assert!(
        missing
            .validate(&|_| None)
            .unwrap_err()
            .0
            .starts_with("invalid native identities:")
    );
    let mut changed = module.clone();
    changed.implementations[0].methods[0].signature.return_type = Ty::Builtin(BuiltinType::Bool);
    assert!(changed.validate(&|_| None).is_err());
    let mut oversized = ModuleDecl::new(module.identity.clone());
    oversized.types = (0..4097)
        .map(|index| TypeDef {
            name: format!("Type{index}"),
            kind: TypeDefKind::Enum,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        })
        .collect();
    assert_eq!(
        oversized.declared_definitions(&cancel).unwrap_err().0,
        "too many native declarations"
    );

    let other = root.child(DefinitionKind::Trait, "Other", 0).unwrap();
    let other_output = other
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    // The registering module may use a trait from another module in its package,
    // but each associated output still has to name a member of that trait.
    let mut provider = ModuleDecl::new(ModuleIdentity::new("pkg", ["provider"]).unwrap());
    let mut implementation = module.implementations[0].clone();
    implementation.methods[0].implementation = CallableImplementation::Script;
    provider.implementations.push(implementation);
    provider.validate(&|_| None).unwrap();
    let mut wrong_receiver = provider.clone();
    wrong_receiver.implementations[0].methods[0]
        .signature
        .params
        .push(Param {
            name: "self".into(),
            mutable: false,
            ty: Ty::Builtin(BuiltinType::Bool),
        });
    assert_eq!(
        wrong_receiver.validate(&|_| None).unwrap_err().0,
        "invalid implementation receiver parameter"
    );
    provider.implementations[0]
        .trait_type
        .as_mut()
        .unwrap()
        .associated_types = [(other_output.clone(), Ty::Builtin(BuiltinType::I32))].into();
    assert_eq!(
        provider.validate(&|_| None).unwrap_err().0,
        "invalid native associated output identity"
    );

    let mut invalid = contract.clone();
    invalid.associated_types[0].declaration = other_output;
    assert!(!trait_valid(&invalid, &owner, &cancel));
    assert!(trait_valid(&contract, &owner, &cancel));
}
