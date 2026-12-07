use crate::{
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        fingerprint,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects, HostPassingStyle,
            HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
        module::ModuleDecl,
        verify::{
            DeclarationValidationError, aggregate_shape_valid, function_valid,
            type_definition_valid, validate_native_declarations,
        },
        wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
    },
    decode_limits::MAX_NESTED_RECORDS,
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity,
    references::{DefinitionReferenceError, DefinitionReferences},
    wire::PortableDefinitionTable,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, validation::Parameters},
    visibility::Visibility,
};
use std::{ptr, slice};

fn fixture() -> ModuleDecl {
    let mut module = ModuleDecl::new(ModuleIdentity::single_file("host_policy"));
    module.types.push(TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
        }),
        generic_params: vec![],
        bounds: vec![],
        variants: vec![],
        fields: vec![FieldDef {
            host_policy: Some(HostFieldPolicy { readable: true }),
            visibility: Visibility::Public,
            name: "hp".into(),
            ty: Ty::builtin(BuiltinType::I32),
            mutable: true,
        }],
    });
    let player = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let heal = module.definition(DefinitionKind::Function, "heal").unwrap();
    module.functions.push(FnDecl {
        host_policy: Some(HostCallPolicy {
            passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
            effects: HostFunctionEffects {
                may_mutate_host_state: true,
                ..Default::default()
            },
        }),
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(heal),
        signature: FnSignatureCore {
            name: "heal".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![
                Param {
                    name: "player".into(),
                    ty: Ty::host(player.clone()),
                    mutable: false,
                },
                Param {
                    name: "amount".into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    mutable: false,
                },
            ],
            return_type: Ty::builtin(BuiltinType::I32),
        },
    });
    module
}

#[test]
fn host_field_ref_rejects_wrong_kinds_and_duplicate_occurrences() {
    let module = fixture();
    let player = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let script = module.definition(DefinitionKind::Struct, "Player").unwrap();
    let duplicate_owner = player
        .parent()
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 1)
        .unwrap();
    for id in [
        player.child(DefinitionKind::Method, "hp", 0).unwrap(),
        player.child(DefinitionKind::Field, "hp", 1).unwrap(),
        script.child(DefinitionKind::Field, "hp", 0).unwrap(),
        duplicate_owner
            .child(DefinitionKind::Field, "hp", 0)
            .unwrap(),
    ] {
        assert_eq!(
            HostFieldRef::new(id),
            Err(DefinitionReferenceError::InvalidContract)
        );
    }
}

#[test]
fn host_field_ref_resolves_only_the_exact_owner_and_member() {
    let mut module = fixture();
    let declaration = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let id = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap()
        .child(DefinitionKind::Field, "hp", 0)
        .unwrap();
    let hp = HostFieldRef::new(id.clone()).unwrap();
    let mut owner = TypeDeclaration {
        declaration,
        definition: module.types.remove(0),
    };
    assert_eq!(hp.field(), &id);
    assert_eq!(hp.owner(), &owner.declaration);
    assert!(ptr::eq(
        hp.resolve(&owner).unwrap(),
        &owner.definition.fields[0]
    ));

    let missing = HostFieldRef::new(
        owner
            .declaration
            .child(DefinitionKind::Field, "mana", 0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        missing.resolve(&owner),
        Err(DefinitionReferenceError::InvalidContract)
    );

    owner.declaration = ModuleDecl::new(ModuleIdentity::single_file("other_host_policy"))
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    assert_eq!(
        hp.resolve(&owner),
        Err(DefinitionReferenceError::InvalidContract)
    );
}

#[test]
fn host_field_ref_requires_handle_eligibility_but_not_readability() {
    let mut module = fixture();
    let declaration = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let hp = HostFieldRef::new(declaration.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let mut owner = TypeDeclaration {
        declaration,
        definition: module.types.remove(0),
    };
    let TypeDefKind::Host(mut policy) = owner.definition.kind else {
        unreachable!("fixture declares a Host type");
    };
    owner.definition.fields[0].host_policy = Some(HostFieldPolicy { readable: false });
    let field = hp.resolve(&owner).unwrap();
    assert!(ptr::eq(field, &owner.definition.fields[0]));
    assert!(!field.host_policy.unwrap().readable);
    assert!(field.mutable);
    assert_eq!(field.ty, Ty::builtin(BuiltinType::I32));

    policy.ownership = HostTypeOwnership::Opaque;
    owner.definition.kind = TypeDefKind::Host(policy);
    assert!(type_definition_valid(
        &owner.definition,
        &owner.declaration,
        &Default::default()
    ));
    assert_eq!(
        hp.resolve(&owner),
        Err(DefinitionReferenceError::InvalidContract)
    );
}

fn checked(function: &FnDecl) -> bool {
    let CallableImplementation::Native(id) = &function.implementation else {
        return false;
    };
    function_valid(function, id, &Parameters::new(), None, &Default::default())
        && validate_native_declarations(
            slice::from_ref(&NativeDeclaration {
                declaration: id.clone(),
                function: function.clone(),
                concrete_result: None,
                callable_requirements: vec![],
            }),
            id.module(),
            &Default::default(),
        )
        .is_ok()
}

#[test]
fn host_policy_records_round_trip_without_second_signatures() {
    let module = fixture();
    let cancel = Default::default();
    module.validate(&|_| None).unwrap();
    assert!(checked(&module.functions[0]));
    let heal = module.definition(DefinitionKind::Function, "heal").unwrap();
    let player = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let encoding = PortableDefinitionTable::encode([&heal, &player]).unwrap();
    let schema = TypeDeclaration {
        declaration: player.clone(),
        definition: module.types[0].clone(),
    };
    let type_record = TypeDeclarationRecord::encode(&schema, &encoding, &cancel).unwrap();
    let declaration = module.native_declarations().unwrap().pop().unwrap();
    let native_record = NativeDeclarationRecord::encode(&declaration, &encoding, &cancel).unwrap();
    let codec = DefaultOptions::new().with_fixint_encoding();
    let bytes = codec.serialize(&type_record).unwrap();
    let type_record: TypeDeclarationRecord = codec.deserialize(&bytes).unwrap();
    let decoding = encoding.table.decode().unwrap();
    assert_eq!(type_record.decode(&decoding, &cancel).unwrap(), schema);

    let mut bytes = codec.serialize(&native_record).unwrap();
    let record: NativeDeclarationRecord = codec.deserialize(&bytes).unwrap();
    let decoded = record.decode(&decoding, &cancel).unwrap();
    assert_eq!(decoded, declaration);
    assert!(checked(&decoded.function));
    // A legacy record starts with the removed operation's Option discriminant.
    // With None, all bytes after it are identical to this record's payload.
    for legacy_tag in [0, 1] {
        bytes[0] = legacy_tag;
        let error = codec
            .deserialize::<NativeDeclarationRecord>(&bytes)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "unsupported native declaration wire layout"
        );
    }
    let mut changed = module.clone();
    changed.types[0].fields[0]
        .host_policy
        .as_mut()
        .unwrap()
        .readable = false;
    changed.validate(&|_| None).unwrap();
    // The source type is unchanged, but exact executable schemas and cache inputs are not.
    assert_eq!(changed.types[0].semantic(), schema.definition.semantic());
    assert_ne!(changed.types[0], schema.definition);
    assert_ne!(
        fingerprint::schema(&player, &changed.types[0], &cancel).unwrap(),
        fingerprint::schema(&player, &schema.definition, &cancel).unwrap(),
    );
    assert_ne!(
        changed.compiler_input_bytes(&cancel).unwrap(),
        module.compiler_input_bytes(&cancel).unwrap()
    );
}

#[test]
fn registered_host_fields_require_local_checked_schema_access() {
    let mut module = fixture();
    let player = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let hp = HostFieldRef::new(player.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let cancel = Default::default();
    let unregistered = module.compiler_input_bytes(&cancel).unwrap();
    module.host_fields.push(hp.clone());
    assert_ne!(unregistered, module.compiler_input_bytes(&cancel).unwrap());

    let provider = |module: &ModuleDecl| ExecutableModule {
        identity: module.identity.clone(),
        native_declarations: module.native_declarations().unwrap(),
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: player.clone(),
            definition: module.types[0].clone(),
        }],
        host_fields: module.host_fields.clone(),
    };
    let mut field_ids = Vec::new();
    provider(&module)
        .visit_definition_ids(
            &mut |id| {
                if id.kind() == Some(DefinitionKind::Field) {
                    field_ids.push(id.clone());
                }
                Ok(())
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(field_ids, [hp.field().clone()]);

    let invalid = Err(DefinitionReferenceError::InvalidContract);
    for (readable, mutable) in [(true, false), (false, true), (true, true)] {
        let field = &mut module.types[0].fields[0];
        field.host_policy = Some(HostFieldPolicy { readable });
        field.mutable = mutable;
        let mut executable = provider(&module);
        if readable {
            module.validate(&|_| None).unwrap();
            executable.validate_host_fields(&cancel).unwrap();
        } else {
            assert!(module.validate(&|_| None).is_err());
            assert_eq!(executable.validate_host_fields(&cancel), invalid);
            executable.host_fields.clear();
            executable.validate_host_fields(&cancel).unwrap();
        }
    }
    module.host_fields.push(hp.clone());
    assert!(module.validate(&|_| None).is_err());
    assert_eq!(provider(&module).validate_host_fields(&cancel), invalid);
    module.host_fields.pop();
    module.validate(&|_| None).unwrap();

    let mut executable = provider(&module);
    executable.host_schemas[0].definition.name = "OtherPlayer".into();
    assert_eq!(executable.validate_host_fields(&cancel), invalid);
    executable = provider(&module);
    executable.host_schemas.clear();
    assert_eq!(executable.validate_host_fields(&cancel), invalid);

    let foreign = ModuleDecl::new(ModuleIdentity::single_file("other_host_policy"))
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    module.host_fields[0] =
        HostFieldRef::new(foreign.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    assert!(module.validate(&|_| None).is_err());
    let mut executable = provider(&module);
    executable.host_schemas[0].declaration = foreign;
    assert_eq!(executable.validate_host_fields(&cancel), invalid);
}

#[test]
fn host_policy_checks_unused_inherited_binders_on_the_executable_template() {
    let mut module = fixture();
    let owner = module.definition(DefinitionKind::Trait, "Service").unwrap();
    let id = owner.child(DefinitionKind::Method, "heal", 0).unwrap();
    let mut method = module.functions.remove(0);
    method.implementation = CallableImplementation::Native(id);
    module.traits.push(TraitDef {
        name: "Service".into(),
        methods: vec![method],
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        conversion_adapter: None,
    });
    let check = |module: &ModuleDecl| {
        validate_native_declarations(
            &module.native_declarations().unwrap(),
            &module.identity,
            &Default::default(),
        )
    };
    check(&module).unwrap();
    module.traits[0].generic_params.push(GenericParam {
        owner: owner.into(),
        position: 0,
    });
    assert_eq!(check(&module), Err(DeclarationValidationError::Invalid));
}

#[test]
fn host_policy_rejects_invalid_borrow_access_and_immutable_configuration_shapes() {
    let oversized = ((MAX_NESTED_RECORDS + 1) as u64).to_le_bytes();
    let error = DefaultOptions::new()
        .with_fixint_encoding()
        .deserialize::<HostCallPolicy>(&oversized)
        .unwrap_err()
        .to_string();
    assert!(error.contains("nested declaration"), "{error}");
    let module = fixture();
    let original = &module.functions[0];
    let mut function = original.clone();
    function.host_policy = None;
    assert!(!checked(&function));
    function.signature.params[0].ty = Ty::tuple(vec![function.signature.params[0].ty.clone()]);
    assert!(!checked(&function));
    function = original.clone();
    function.signature.params[1].name = function.signature.params[0].name.clone();
    assert!(!checked(&function));
    function = original.clone();
    function.host_policy.as_mut().unwrap().passing.pop();
    assert!(!checked(&function));
    function = original.clone();
    function.host_policy.as_mut().unwrap().passing[1] = HostPassingStyle::UniqueBorrow;
    assert!(!checked(&function));
    function.signature.params[1].ty = Ty::builtin(BuiltinType::String);
    function.host_policy.as_mut().unwrap().passing[1] = HostPassingStyle::SharedBorrow;
    assert!(checked(&function));
    function
        .host_policy
        .as_mut()
        .unwrap()
        .effects
        .may_read_immutable_configuration = true;
    assert!(!checked(&function));
    function
        .host_policy
        .as_mut()
        .unwrap()
        .passing
        .fill(HostPassingStyle::Owned);
    function.signature.params[0].ty = Ty::builtin(BuiltinType::I32);
    assert!(checked(&function));
    function.signature.params[0].ty = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    assert!(!checked(&function));
    let option = binding::option_declaration();
    function.signature.params[0].ty = Ty::enumeration(NominalTy {
        declaration: option,
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    });
    assert!(checked(&function));
    let mut ordinary = module.types[0].clone();
    ordinary.kind = TypeDefKind::Struct;
    assert!(!aggregate_shape_valid(&ordinary, &Default::default()));
    ordinary.fields[0].host_policy = None;
    assert!(aggregate_shape_valid(&ordinary, &Default::default()));
}
