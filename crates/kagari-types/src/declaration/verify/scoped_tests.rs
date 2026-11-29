use crate::{
    callable::CallableImplementation,
    declaration::{
        AssociatedTypeDef, FnDecl, NativeDeclaration, Param, TraitDef, TypeDef, TypeDefKind,
        module::{ImplDecl, ModuleDecl},
        names::{ExportName, NameNamespace},
        native::{NativeTypeConstructor, language_type},
        requirement::NativeCallableRequirement,
        script::ScriptExpr,
        verify::{
            DeclarationValidationError, Parameters, function_valid, scalar_const_valid,
            trait_valid, types_in_scope, validate_native_declarations,
        },
    },
    range::RangeKind,
    reference::ReferenceAccess,
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, substitution::TypeTransformError},
};
use kagari_common::cancellation::CancellationToken;
use kagari_common::identity::{
    DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity,
    map::DefinitionContext,
    mapping::DefinitionMapper,
    scoped::{DefinitionReferences, RemapDefinitions},
    table::{DefinitionId, DefinitionTableBuilder},
};
use rstest::rstest;
use std::{collections::BTreeSet, slice};

fn interface() -> DefinitionPath {
    DefinitionPath {
        module: ModuleIdentity::single_file("scope"),
        path: vec![DefinitionPathSegment {
            kind: DefinitionKind::Trait,
            name: "Output".into(),
            occurrence: 0,
        }],
    }
}

#[rstest]
#[case::nul(0)]
#[case::ascii_end(0x7f)]
#[case::before_surrogates(0xd7ff)]
#[case::after_surrogates(0xe000)]
#[case::supplementary(0x1f642)]
#[case::maximum_scalar(0x10ffff)]
fn canonical_character_constants_reject_numeric_aliases(#[case] scalar: u32) {
    let character = Ty::Builtin(BuiltinType::Char);
    let value = format!("const-v1:char:{scalar:08x}");
    assert!(scalar_const_valid(&character, &value));
    assert!(!scalar_const_valid(&Ty::Builtin(BuiltinType::U32), &value));
}

#[rstest]
#[case::surrogate_start("const-v1:char:0000d800")]
#[case::surrogate_end("const-v1:char:0000dfff")]
#[case::beyond_unicode("const-v1:char:00110000")]
#[case::wide_payload("const-v1:char:100000061")]
#[case::short_hex("const-v1:char:61")]
#[case::uppercase_hex("const-v1:char:0000006A")]
#[case::explicit_plus("const-v1:char:+0000061")]
#[case::integer_tag("const-v1:i32:97")]
fn noncanonical_character_constants_are_rejected(#[case] value: &str) {
    let character = Ty::Builtin(BuiltinType::Char);
    assert!(!scalar_const_valid(&character, value), "{value}");
}

#[test]
fn scoped_validation_preserves_kind_member_and_host_identity_rules() {
    let context = DefinitionContext::new().unwrap();
    let declaration = context.intern(&interface()).unwrap();
    let member = context
        .intern_child(declaration, DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let mut nominal = NominalTy {
        declaration,
        arguments: vec![],
        associated_types: [(member, Ty::Builtin(BuiltinType::I32))].into(),
    };
    let mut cases = vec![(Ty::Trait(nominal.clone()), true)];
    let (_, value) = nominal.associated_types.pop_first().unwrap();
    let wrong_member = context
        .intern_child(declaration, DefinitionKind::AssociatedType, "Item", 1)
        .unwrap();
    nominal.associated_types.insert(wrong_member, value);
    cases.push((Ty::Trait(nominal), false));
    let host = DefinitionPath {
        module: ModuleIdentity::single_file("game"),
        path: vec![DefinitionPathSegment {
            kind: DefinitionKind::HostType,
            name: "Entity".into(),
            occurrence: 0,
        }],
    };
    cases.push((Ty::Host(context.intern(&host).unwrap()), true));
    let mut wrong_host = host;
    wrong_host.path.last_mut().unwrap().kind = DefinitionKind::Struct;
    cases.push((Ty::Host(context.intern(&wrong_host).unwrap()), false));
    let mut wrong_nominal = interface();
    wrong_nominal.path.last_mut().unwrap().kind = DefinitionKind::Struct;
    cases.push((
        Ty::Trait(NominalTy {
            declaration: context.intern(&wrong_nominal).unwrap(),
            arguments: vec![],
            associated_types: Default::default(),
        }),
        false,
    ));
    for (ty, accepted) in cases {
        let cancel = Default::default();
        assert_eq!(
            types_in_scope([&ty], &[], &cancel, &context.snapshot()),
            accepted
        );
        let foreign = DefinitionTableBuilder::new().unwrap().freeze();
        assert!(!types_in_scope([&ty], &[], &cancel, &foreign));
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
    let context = DefinitionContext::new().unwrap();
    let external = ModuleIdentity::single_file("external");
    let root = context.intern_root(&external).unwrap();
    let definition = |kind, name| context.intern_child(root, kind, name, 0).unwrap();
    let plain = definition(DefinitionKind::Struct, "Point");
    let choice = definition(DefinitionKind::Enum, "Choice");
    let host = definition(DefinitionKind::HostType, "Point");
    let storage = definition(DefinitionKind::NativeType, "Storage");
    let interface = definition(DefinitionKind::Trait, "Container");
    let associated = context
        .intern_child(interface, DefinitionKind::AssociatedType, "Element", 0)
        .unwrap();
    let string = NativeTypeConstructor::String;
    let range = NativeTypeConstructor::Range(RangeKind::Exclusive);
    let string_id = context.intern(&string.declaration()).unwrap();
    let range_id = context.intern(&range.declaration()).unwrap();
    let integer = Ty::Builtin(BuiltinType::I32);
    let range_value = Ty::Range(Box::new(integer.clone()), RangeKind::Exclusive);
    let wrap = |params| Ty::Function {
        params,
        result: Box::new(Ty::Builtin(BuiltinType::Unit)),
    };
    let mut module = ModuleDecl::new(ModuleIdentity::single_file("provider"));
    module.exports.extend([
        (ExportName::new(NameNamespace::Type, "Player"), host),
        (ExportName::new(NameNamespace::Type, "Buffer"), storage),
    ]);
    module.implementations.push(ImplDecl {
        for_type: integer,
        generic_params: vec![],
        bounds: vec![],
        trait_type: None,
        methods: vec![FnDecl {
            host_policy: None,
            name: "callback".into(),
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: wrap(vec![
                Ty::Struct(bare_nominal(plain)),
                Ty::Enum(bare_nominal(choice)),
                Ty::Trait(bare_nominal(interface)),
                Ty::Host(host),
                Ty::NativeObject(bare_nominal(storage)),
                Ty::Builtin(BuiltinType::String),
                range_value,
            ]),
        }],
    });
    let table = module.collect_definitions(&context).unwrap();
    assert_eq!(
        NativeTypeConstructor::from_definition(string_id, &table),
        Some(string)
    );
    assert_eq!(
        NativeTypeConstructor::from_definition(range_id, &table),
        Some(range)
    );
    assert!(language_type(
        string_id,
        &table,
        "kagari-alloc",
        "string",
        "String"
    ));
    // No foreign schema or active source module is necessary to check these references.
    let owner = module.identity.clone();
    let receiver_owner = |_: &Ty| Some(owner.clone());
    module.validate(&receiver_owner, &table).unwrap();
    for invalid in [
        Ty::Struct(bare_nominal(host)),
        Ty::Enum(bare_nominal(plain)),
        Ty::Trait(bare_nominal(plain)),
        Ty::Host(plain),
        Ty::NativeObject(bare_nominal(associated)),
        Ty::NativeObject(bare_nominal(string_id)),
        Ty::NativeObject(NominalTy {
            arguments: vec![Ty::Builtin(BuiltinType::I32)],
            ..bare_nominal(range_id)
        }),
    ] {
        module.implementations[0].methods[0].return_type = wrap(vec![invalid.clone()]);
        assert_eq!(
            module.validate(&receiver_owner, &table).unwrap_err().0,
            "unsupported type in initial native API",
            "{invalid:?}"
        );
    }
}

#[test]
fn structured_extras_validate_nominal_types_in_both_native_and_script_routes() {
    let context = DefinitionContext::new().unwrap();
    let identity = ModuleIdentity::single_file("provider");
    let root = context.intern_root(&identity).unwrap();
    let native = context
        .intern_child(root, DefinitionKind::Function, "provide", 0)
        .unwrap();
    let script = context
        .intern_child(root, DefinitionKind::Function, "wrap", 0)
        .unwrap();
    let interface = context
        .intern_child(root, DefinitionKind::Trait, "View", 0)
        .unwrap();
    let member = context
        .intern_child(interface, DefinitionKind::Method, "inspect", 0)
        .unwrap();
    let storage = context
        .intern_child(root, DefinitionKind::NativeType, "Storage", 0)
        .unwrap();
    let string = context
        .intern(&NativeTypeConstructor::String.declaration())
        .unwrap();
    let table = context.snapshot();
    let concrete = Ty::NativeObject(bare_nominal(storage));
    let invalid = Ty::NativeObject(bare_nominal(string));
    let function = FnDecl {
        host_policy: None,
        name: "provide".into(),
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(native),
        generic_params: vec![],
        bounds: vec![],
        params: vec![],
        return_type: Ty::Trait(bare_nominal(interface)),
    };
    let mut declaration = NativeDeclaration {
        declaration: native,
        function: function.clone(),
        path_operation: None,
        concrete_result: Some(concrete.clone()),
        callable_requirements: vec![NativeCallableRequirement {
            receiver: concrete.clone(),
            interface: bare_nominal(interface),
            member,
            arguments: vec![concrete.clone()],
        }],
    };
    let cancel = Default::default();
    let validate = |item: &NativeDeclaration| {
        validate_native_declarations(slice::from_ref(item), &identity, &table, &cancel)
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
        name: "wrap".into(),
        implementation: CallableImplementation::Script,
        ..function
    });
    for (argument, accepted) in [(concrete, true), (invalid, false)] {
        module.script_bodies.insert(
            script,
            ScriptExpr::Call {
                callee: Box::new(ScriptExpr::Definition(native)),
                type_arguments: vec![argument],
                arguments: vec![],
            },
        );
        let checked = module.validate_script_bodies(&table, &cancel);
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
fn canonical_type_order_ignores_interning_and_associated_member_order() {
    let cancel = Default::default();
    let source = DefinitionContext::new().unwrap();
    let declaration = source.intern(&interface()).unwrap();
    let first = source
        .intern_child(declaration, DefinitionKind::AssociatedType, "A", 0)
        .unwrap();
    let last = source
        .intern_child(declaration, DefinitionKind::AssociatedType, "Z", 0)
        .unwrap();
    let source_table = source.snapshot();
    let i32_type = Ty::Builtin(BuiltinType::I32);
    let bool_type = Ty::Builtin(BuiltinType::Bool);
    let nominal = |a, z| NominalTy {
        declaration,
        arguments: vec![Ty::Array(Box::new(i32_type.clone()))],
        associated_types: [(first, a), (last, z)].into(),
    };
    let cases = vec![
        Ty::Trait(nominal(i32_type.clone(), bool_type.clone())),
        Ty::Trait(nominal(bool_type.clone(), i32_type.clone())),
        Ty::Parameter {
            owner: first,
            position: 1,
        },
        Ty::Parameter {
            owner: last,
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
            member: first,
        },
    ];
    let mut paths = BTreeSet::new();
    cases
        .visit_definition_ids(
            &mut |id| {
                paths.insert(source_table.resolve(*id)?.to_path());
                Ok(())
            },
            &cancel,
        )
        .unwrap();
    let mut builder = DefinitionTableBuilder::new().unwrap();
    for path in paths.iter().rev() {
        builder.intern_path(path).unwrap();
    }
    let table = builder.freeze();
    let scoped = cases
        .remap_definitions(&mut DefinitionMapper::new(
            &mut |id| Ok(table.lookup(&source_table.resolve(*id)?.to_path()).unwrap()),
            &table,
            &cancel,
        ))
        .unwrap();
    for (left_index, left) in cases.iter().enumerate() {
        for (right_index, right) in cases.iter().enumerate() {
            assert_eq!(
                scoped[left_index].canonical_cmp(&scoped[right_index], &table, &cancel),
                Ok(left.cmp(right))
            );
        }
    }
    let merged = GenericBound::normalize(
        scoped.iter().rev().map(|ty| GenericBound {
            ty: ty.clone(),
            constraints: vec![],
        }),
        &table,
        &cancel,
    )
    .unwrap();
    let mut order = (0..cases.len()).collect::<Vec<_>>();
    order.sort_by_key(|index| &cases[*index]);
    assert_eq!(
        merged.iter().map(|bound| &bound.ty).collect::<Vec<_>>(),
        order
            .iter()
            .map(|index| &scoped[*index])
            .collect::<Vec<_>>()
    );
    let foreign = DefinitionTableBuilder::new().unwrap().freeze();
    assert_eq!(
        scoped[0].canonical_cmp(&scoped[4], &foreign, &cancel),
        Err(TypeTransformError::InvalidContract)
    );
    cancel.cancel();
    assert_eq!(
        scoped[0].canonical_cmp(&scoped[0], &table, &cancel),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn native_declarations_validate_scoped_binders_and_canonical_constraints() {
    let cancel = Default::default();
    let context = DefinitionContext::new().unwrap();
    let module = ModuleIdentity::single_file("scope");
    let root = context.intern_root(&module).unwrap();
    // Allocate in reverse spelling order; numeric sorting would reject [A, Z].
    let z = context
        .intern_child(root, DefinitionKind::Trait, "Z", 0)
        .unwrap();
    let a = context
        .intern_child(root, DefinitionKind::Trait, "A", 0)
        .unwrap();
    let function = context
        .intern_child(root, DefinitionKind::Function, "consume", 0)
        .unwrap();
    let argument = Ty::Parameter {
        owner: function,
        position: 0,
    };
    let mut declaration = NativeDeclaration {
        path_operation: None,
        declaration: function,
        concrete_result: None,
        callable_requirements: vec![],
        function: FnDecl {
            host_policy: None,
            name: "consume".into(),
            method_policy: Default::default(),
            implementation: CallableImplementation::Native(function),
            generic_params: vec![GenericParam {
                owner: function,
                position: 0,
            }],
            bounds: vec![GenericBound {
                ty: argument.clone(),
                constraints: [a, z]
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
    };
    let table = context.snapshot();
    let validate = |declaration: &NativeDeclaration| {
        let result =
            validate_native_declarations(slice::from_ref(declaration), &module, &table, &cancel);
        assert_eq!(
            function_valid(
                &declaration.function,
                declaration.declaration,
                &Parameters::new(),
                None,
                &cancel,
                &table
            ),
            result.is_ok()
        );
        result
    };
    assert_eq!(validate(&declaration), Ok(()));
    let mut free = declaration.clone();
    free.function.params.push(Param {
        name: "self".into(),
        ty: free.function.return_type.clone(),
        mutable: false,
    });
    assert_eq!(validate(&free), Ok(()));
    free.function.method_policy.receiver_access = Some(ReferenceAccess::Shared);
    assert_eq!(validate(&free), Err(DeclarationValidationError::Invalid));
    declaration.function.bounds[0].constraints.reverse();
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Invalid)
    );
    let original = declaration.function.bounds[0]
        .constraints
        .iter()
        .rev()
        .cloned()
        .collect::<Vec<_>>();
    declaration.function.bounds = GenericBound::normalize(
        declaration
            .function
            .bounds
            .iter()
            .chain(&declaration.function.bounds)
            .cloned(),
        &table,
        &cancel,
    )
    .unwrap();
    assert_eq!(declaration.function.bounds[0].constraints, original);
    assert_eq!(validate(&declaration), Ok(()));
    let invalid_scope = DefinitionTableBuilder::new().unwrap().freeze();
    assert_eq!(
        GenericBound::normalize(declaration.function.bounds.clone(), &invalid_scope, &cancel),
        Err(TypeTransformError::InvalidContract)
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        GenericBound::normalize(declaration.function.bounds.clone(), &table, &cancelled),
        Err(TypeTransformError::Cancelled)
    );
    let mut declarations = ModuleDecl::new(module.clone());
    declarations.functions.push(declaration.function.clone());
    assert_eq!(
        declarations.native_declarations(&table).unwrap(),
        vec![declaration.clone()]
    );
    let mut wrong_owner = declaration.clone();
    wrong_owner.function.generic_params[0].owner = a;
    assert_eq!(
        validate(&wrong_owner),
        Err(DeclarationValidationError::Invalid)
    );
    let mut wrong_name = declaration.clone();
    wrong_name.function.name = "other".into();
    assert_eq!(
        validate(&wrong_name),
        Err(DeclarationValidationError::Invalid)
    );
    let foreign = DefinitionTableBuilder::new().unwrap().freeze();
    assert_eq!(
        validate_native_declarations(slice::from_ref(&declaration), &module, &foreign, &cancel),
        Err(DeclarationValidationError::Invalid)
    );
    cancel.cancel();
    assert_eq!(
        validate(&declaration),
        Err(DeclarationValidationError::Cancelled)
    );
}

#[test]
fn trait_members_require_the_retained_scope_and_exact_parent() {
    let cancel = Default::default();
    let context = DefinitionContext::new().unwrap();
    let root = context
        .intern_root(&ModuleIdentity::single_file("traits"))
        .unwrap();
    let owner = context
        .intern_child(root, DefinitionKind::Trait, "Source", 0)
        .unwrap();
    let before = context.snapshot();
    let output = context
        .intern_child(owner, DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    context
        .intern_child(owner, DefinitionKind::Method, "read", 0)
        .unwrap();
    let contract = TraitDef {
        name: "Source".into(),
        associated_consts: vec![],
        associated_types: vec![AssociatedTypeDef {
            declaration: output,
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: vec![],
        }],
        supertraits: vec![],
        generic_params: vec![],
        bounds: vec![],
        methods: vec![FnDecl {
            host_policy: None,
            name: "read".into(),
            implementation: CallableImplementation::Required,
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::Projection {
                receiver: Box::new(Ty::SelfType(owner)),
                interface: Box::new(NominalTy {
                    declaration: owner,
                    arguments: vec![],
                    associated_types: Default::default(),
                }),
                member: output,
                arguments: vec![],
            },
            method_policy: Default::default(),
        }],
        conversion_adapter: None,
    };
    let retained = context.snapshot();
    assert!(trait_valid(&contract, owner, &cancel, &retained));
    let mut module = ModuleDecl::new(retained.resolve(owner).unwrap().module().clone());
    module.traits.push(contract.clone());
    assert!(module.validate(&|_| None, &retained).is_ok());
    assert!(module.validate(&|_| None, &before).is_err());
    let binding = context
        .intern_child(root, DefinitionKind::Function, "read_binding", 0)
        .unwrap();
    module
        .implement_trait(
            &contract,
            ImplDecl {
                generic_params: vec![],
                bounds: vec![],
                trait_type: Some(NominalTy {
                    declaration: owner,
                    arguments: vec![],
                    associated_types: [(output, Ty::Builtin(BuiltinType::I32))].into(),
                }),
                for_type: Ty::Builtin(BuiltinType::I32),
                methods: vec![],
            },
            &[("read", binding)],
            &context,
        )
        .unwrap();
    assert_eq!(
        module.implementations[0].methods[0].return_type,
        Ty::Builtin(BuiltinType::I32)
    );
    let implemented = context.snapshot();
    assert!(module.validate(&|_| None, &implemented).is_ok());
    assert!(module.validate(&|_| None, &retained).is_err());
    let mut changed = module.clone();
    changed.implementations[0].methods[0].return_type = Ty::Builtin(BuiltinType::Bool);
    assert!(changed.validate(&|_| None, &implemented).is_err());
    let foreign_context = DefinitionContext::new().unwrap();
    let count = foreign_context.snapshot().len();
    assert!(module.collect_definitions(&foreign_context).is_err());
    assert_eq!(foreign_context.snapshot().len(), count);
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
    assert!(oversized.collect_definitions(&foreign_context).is_err());
    assert_eq!(foreign_context.snapshot().len(), count);

    assert!(!trait_valid(&contract, owner, &cancel, &before));
    let foreign = DefinitionContext::new().unwrap();
    assert!(!trait_valid(&contract, owner, &cancel, &foreign.snapshot()));
    let other = context
        .intern_child(root, DefinitionKind::Trait, "Other", 0)
        .unwrap();
    let other_output = context
        .intern_child(other, DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    // A foreign owner is checked later in HIR, but its member IDs must
    // already be scoped correctly before lowering them to associated names.
    let mut provider = ModuleDecl::new(ModuleIdentity::single_file("provider"));
    let mut implementation = module.implementations[0].clone();
    implementation.methods[0].implementation = CallableImplementation::Script;
    provider.implementations.push(implementation);
    let definitions = provider.collect_definitions(&context).unwrap();
    provider.validate(&|_| None, &definitions).unwrap();
    let mut wrong_receiver = provider.clone();
    wrong_receiver.implementations[0].methods[0]
        .params
        .push(Param {
            name: "self".into(),
            mutable: false,
            ty: Ty::Builtin(BuiltinType::Bool),
        });
    assert_eq!(
        wrong_receiver
            .validate(&|_| None, &definitions)
            .unwrap_err()
            .0,
        "invalid implementation receiver parameter"
    );
    provider.implementations[0]
        .trait_type
        .as_mut()
        .unwrap()
        .associated_types = [(other_output, Ty::Builtin(BuiltinType::I32))].into();
    assert_eq!(
        provider.validate(&|_| None, &definitions).unwrap_err().0,
        "invalid scoped implementation header"
    );

    let mut invalid = contract.clone();
    invalid.associated_types[0].declaration = other_output;
    assert!(!trait_valid(&invalid, owner, &cancel, &context.snapshot()));
    assert!(trait_valid(&contract, owner, &cancel, &retained));
}
