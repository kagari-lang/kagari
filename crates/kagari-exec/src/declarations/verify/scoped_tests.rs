use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    module::{ImplDecl, ModuleDecl},
    names::ExportName,
    native::{NativeStorageLayout, is_buffer_declaration, is_foundation_provider},
    reference::ReferenceAccess,
    script::ScriptExpr,
    verify::{
        DeclarationValidationError, function_valid, scalar_const_valid, trait_valid,
        type_definition_valid, validate_native_declarations,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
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
        GenericBound, GenericParam, NominalTy, Ty, TyKind,
        substitution::{MAX_TYPE_NODES, TypeTransformError},
        validation::Parameters,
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
    let character = Ty::builtin(BuiltinType::Char);
    for scalar in [0, 0x7f, 0xd7ff, 0xe000, 0x1f642, 0x10ffff] {
        let value = format!("const-v1:char:{scalar:08x}");
        assert!(scalar_const_valid(&character, &value), "{value}");
        assert!(
            !scalar_const_valid(&Ty::builtin(BuiltinType::U32), &value),
            "{value}"
        );
    }
}

#[test]
fn noncanonical_character_constants_are_rejected() {
    let character = Ty::builtin(BuiltinType::Char);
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
    let integer = Ty::builtin(BuiltinType::I32);
    let range_value = Ty::range(Box::new(integer.clone()), RangeKind::Exclusive);
    let wrap = |params| {
        Ty::new(TyKind::Function {
            params,
            result: Box::new(Ty::builtin(BuiltinType::Unit)),
        })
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
                    Ty::structure(bare_nominal(plain.clone())),
                    Ty::enumeration(bare_nominal(choice)),
                    Ty::interface(bare_nominal(interface.clone())),
                    Ty::host(host.clone()),
                    Ty::native_object(bare_nominal(storage)),
                    Ty::builtin(BuiltinType::String),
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
        Ty::structure(bare_nominal(host)),
        Ty::enumeration(bare_nominal(plain.clone())),
        Ty::interface(bare_nominal(plain.clone())),
        Ty::host(plain),
        Ty::native_object(bare_nominal(associated)),
        Ty::native_object(bare_nominal(string_id)),
        Ty::native_object(NominalTy {
            arguments: vec![Ty::builtin(BuiltinType::I32)],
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
    let concrete = Ty::native_object(bare_nominal(storage));
    let invalid = Ty::native_object(bare_nominal(string));
    let function = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(native.clone()),
        signature: FnSignatureCore {
            name: "provide".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::interface(bare_nominal(interface.clone())),
        },
    };
    let mut declaration = NativeDeclaration {
        declaration: native.clone(),
        function: function.clone(),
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
    let mut oversized = declaration.clone();
    oversized.concrete_result = None;
    // A small shared DAG whose expanded tree far exceeds the type-node limit.
    oversized.function.signature.return_type = (0..26)
        .fold(Ty::builtin(BuiltinType::I32), |ty, _| {
            Ty::tuple(vec![ty.clone(), ty])
        });
    assert_eq!(
        validate(&oversized),
        Err(DeclarationValidationError::Invalid)
    );
    assert!(!function_valid(
        &oversized.function,
        &native,
        &Parameters::new(),
        None,
        &cancel,
    ));
    for recovery in [Ty::infer(17), Ty::unknown(), Ty::error()] {
        let mut unresolved = declaration.clone();
        unresolved.callable_requirements[0].arguments[0] =
            Ty::array(Box::new(Ty::tuple(vec![recovery])));
        assert_eq!(
            validate(&unresolved),
            Err(DeclarationValidationError::Invalid)
        );
    }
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
    let i32_type = Ty::builtin(BuiltinType::I32);
    let bool_type = Ty::builtin(BuiltinType::Bool);
    let nominal = |a, z| NominalTy {
        declaration: declaration.clone(),
        arguments: vec![Ty::array(Box::new(i32_type.clone()))],
        associated_types: [(first.clone(), a), (last.clone(), z)].into(),
    };
    let cases = vec![
        Ty::interface(nominal(i32_type.clone(), bool_type.clone())),
        Ty::interface(nominal(bool_type.clone(), i32_type.clone())),
        Ty::parameter(GenericParam {
            owner: (&first).into(),
            position: 1,
        }),
        Ty::parameter(GenericParam {
            owner: (&last).into(),
            position: 0,
        }),
        Ty::new(TyKind::Function {
            params: vec![bool_type.clone()],
            result: Box::new(i32_type.clone()),
        }),
        Ty::new(TyKind::Function {
            params: vec![bool_type.clone(), i32_type.clone()],
            result: Box::new(bool_type.clone()),
        }),
        Ty::new(TyKind::Projection {
            arguments: vec![i32_type.clone()],
            receiver: Box::new(i32_type.clone()),
            interface: Box::new(nominal(bool_type.clone(), bool_type)),
            member: first.clone(),
        }),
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
    order.sort_by_key(|ty| match ty.kind() {
        TyKind::Projection { .. } => (0, 0),
        TyKind::Parameter(GenericParam { owner, .. }) => {
            (1, u8::from(owner.authored() == Some(&last)))
        }
        TyKind::Function { params, .. } => (2, params.len() as u8),
        TyKind::Trait(ty) => (3, u8::from(ty.associated_types[&first] == i32_type)),
        _ => unreachable!(),
    });
    assert_eq!(
        merged.into_iter().map(|bound| bound.ty).collect::<Vec<_>>(),
        order
    );
    let oversized = Ty::tuple(vec![i32_type; MAX_TYPE_NODES]);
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
fn buffer_storage_and_copy_require_the_canonical_owner_and_exact_application() {
    let cancel = CancellationToken::default();
    let module = ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap();
    let root = DefinitionId::root(module.clone()).unwrap();
    let buffer = root.child(DefinitionKind::NativeType, "Buffer", 0).unwrap();
    let binder = |owner: &DefinitionId| GenericParam {
        owner: owner.into(),
        position: 0,
    };
    let mut storage = TypeDef {
        name: "Buffer".into(),
        kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
        generic_params: vec![binder(&buffer)],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    assert!(is_buffer_declaration(&buffer));
    assert!(type_definition_valid(&storage, &buffer, &cancel));
    let other = DefinitionId::root(ModuleIdentity::new("example", ["buffer"]).unwrap()).unwrap();
    let foreign = other
        .child(DefinitionKind::NativeType, "Buffer", 0)
        .unwrap();
    storage.generic_params = vec![binder(&foreign)];
    assert!(!is_buffer_declaration(&foreign));
    assert!(!type_definition_valid(&storage, &foreign, &cancel));
    storage.generic_params.clear();
    assert!(type_definition_valid(&storage, &foreign, &cancel));
    assert!(!type_definition_valid(&storage, &buffer, &cancel));

    let copy = |root: &DefinitionId, occurrence| {
        let owner = root.child(DefinitionKind::Impl, "", occurrence).unwrap();
        let id = owner.child(DefinitionKind::Method, "copy", 0).unwrap();
        let item = binder(&owner);
        let applied = Ty::native_object(NominalTy {
            arguments: vec![item.as_type()],
            ..bare_nominal(buffer.clone())
        });
        let uint = Ty::builtin(BuiltinType::U64);
        let params = [
            ("self", applied.clone()),
            ("source", uint.clone()),
            ("dest", applied),
            ("target", uint.clone()),
            ("count", uint),
        ]
        .into_iter()
        .map(|(name, ty)| Param {
            name: name.into(),
            ty,
            mutable: false,
        })
        .collect();
        NativeDeclaration {
            declaration: id.clone(),
            concrete_result: None,
            callable_requirements: vec![],
            function: FnDecl {
                implementation: CallableImplementation::Native(id),
                host_policy: None,
                method_policy: Default::default(),
                signature: FnSignatureCore {
                    name: "copy".into(),
                    generic_params: vec![item],
                    bounds: vec![],
                    params,
                    return_type: Ty::builtin(BuiltinType::Unit),
                },
            },
        }
    };
    let valid = |record: &NativeDeclaration| {
        validate_native_declarations(
            slice::from_ref(record),
            record.declaration.module(),
            &cancel,
        )
        .is_ok()
    };
    let mut record = copy(&root, 0);
    assert!(is_foundation_provider(&record.declaration) && valid(&record));
    for fake in [copy(&root, 1), copy(&other, 0)] {
        assert!(!is_foundation_provider(&fake.declaration) && !valid(&fake));
    }
    let mut forged = record.clone();
    forged.function.signature.params[2].ty = Ty::native_object(NominalTy {
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        ..bare_nominal(buffer.clone())
    });
    assert!(!valid(&forged));
    record.function.signature.generic_params.clear();
    for index in [0, 2] {
        record.function.signature.params[index].ty = forged.function.signature.params[2].ty.clone();
    }
    assert!(
        !valid(&record),
        "a closed specialization cannot replace the foundation schema"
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
    let argument = Ty::parameter(GenericParam {
        owner: (&function).into(),
        position: 0,
    });
    let mut declaration = NativeDeclaration {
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
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Invalid)
    );
    declaration.function.signature.bounds[0].ty = Ty::builtin(BuiltinType::I32);
    declaration.function.signature.return_type = Ty::builtin(BuiltinType::I32);
    // Even an unused binder cannot be rescued by an exact registration.
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Invalid)
    );
    declaration.function.signature.generic_params.clear();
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
    wrong_owner
        .function
        .signature
        .generic_params
        .push(GenericParam {
            owner: a.into(),
            position: 0,
        });
    assert_eq!(
        validate(&wrong_owner),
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
                return_type: Ty::new(TyKind::Projection {
                    receiver: Box::new(Ty::self_type(owner.clone())),
                    interface: Box::new(NominalTy {
                        declaration: owner.clone(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    }),
                    member: output.clone(),
                    arguments: vec![],
                }),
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
                    associated_types: [(output, Ty::builtin(BuiltinType::I32))].into(),
                }),
                for_type: Ty::builtin(BuiltinType::I32),
                methods: vec![],
            },
            &[("read", binding.clone())],
        )
        .unwrap();
    assert_eq!(
        module.implementations[0].methods[0].signature.return_type,
        Ty::builtin(BuiltinType::I32)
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
    changed.implementations[0].methods[0].signature.return_type = Ty::builtin(BuiltinType::Bool);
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
            ty: Ty::builtin(BuiltinType::Bool),
        });
    assert_eq!(
        wrong_receiver.validate(&|_| None).unwrap_err().0,
        "invalid implementation receiver parameter"
    );
    provider.implementations[0]
        .trait_type
        .as_mut()
        .unwrap()
        .associated_types = [(other_output.clone(), Ty::builtin(BuiltinType::I32))].into();
    assert_eq!(
        provider.validate(&|_| None).unwrap_err().0,
        "invalid native associated output identity"
    );

    let mut invalid = contract.clone();
    invalid.associated_types[0].declaration = other_output;
    assert!(!trait_valid(&invalid, &owner, &cancel));
    assert!(trait_valid(&contract, &owner, &cancel));
}
