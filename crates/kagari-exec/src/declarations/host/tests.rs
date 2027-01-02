use crate::{
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects, HostPassingStyle,
            HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, host_value_function,
            host_value_method, host_value_policy, requires_host_policy,
        },
        verify::{
            DeclarationValidationError, aggregate_shape_valid, function_valid, trait_valid,
            type_definition_valid, validate_native_declarations,
        },
        wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
    },
    decode_limits::MAX_NESTED_RECORDS,
    decode_limits::excessive_sequence,
};
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity,
    definition::DefinitionId,
    references::{DefinitionReferenceError, DefinitionReferences},
    wire::PortableDefinitionTable,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind, validation::Parameters},
    visibility::Visibility,
};
use postcard::{from_bytes, to_allocvec};
use std::{ptr, slice};

fn foreign_player() -> DefinitionId {
    DefinitionId::root(ModuleIdentity::single_file("other_host_policy"))
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap()
}

fn fixture() -> ExecutableModule {
    let identity = ModuleIdentity::single_file("host_policy");
    let root = DefinitionId::root(identity.clone()).unwrap();
    let player = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let heal = root.child(DefinitionKind::Function, "heal", 0).unwrap();
    let definition = TypeDef {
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
    };
    let function = FnDecl {
        host_policy: Some(HostCallPolicy {
            passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
            effects: HostFunctionEffects {
                may_mutate_host_state: true,
                ..Default::default()
            },
        }),
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(heal.clone()),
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
    };
    ExecutableModule {
        identity,
        native_declarations: vec![NativeDeclaration {
            declaration: heal,
            function,
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: player,
            definition,
        }],
        host_fields: vec![],
    }
}

#[test]
fn host_field_ref_rejects_wrong_kinds_and_duplicate_occurrences() {
    let player = fixture().host_schemas.remove(0).declaration;
    let script = player
        .parent()
        .unwrap()
        .child(DefinitionKind::Struct, "Player", 0)
        .unwrap();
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
    let mut owner = fixture().host_schemas.remove(0);
    let id = owner
        .declaration
        .child(DefinitionKind::Field, "hp", 0)
        .unwrap();
    let hp = HostFieldRef::new(id.clone()).unwrap();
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

    owner.declaration = foreign_player();
    assert_eq!(
        hp.resolve(&owner),
        Err(DefinitionReferenceError::InvalidContract)
    );
}

#[test]
fn host_field_ref_requires_handle_eligibility_but_not_readability() {
    let mut owner = fixture().host_schemas.remove(0);
    let hp = HostFieldRef::new(
        owner
            .declaration
            .child(DefinitionKind::Field, "hp", 0)
            .unwrap(),
    )
    .unwrap();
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
    module.validate_host_fields(&cancel).unwrap();
    let declaration = &module.native_declarations[0];
    let schema = &module.host_schemas[0];
    assert!(checked(&declaration.function));
    let encoding =
        PortableDefinitionTable::encode([&declaration.declaration, &schema.declaration]).unwrap();
    let type_record = TypeDeclarationRecord::encode(schema, &encoding, &cancel).unwrap();
    let native_record = NativeDeclarationRecord::encode(declaration, &encoding, &cancel).unwrap();
    let type_bytes = to_allocvec(&type_record).unwrap();
    let type_record: TypeDeclarationRecord = from_bytes(&type_bytes).unwrap();
    let decoding = encoding.table.decode(&Default::default()).unwrap();
    assert_eq!(&type_record.decode(&decoding, &cancel).unwrap(), schema);

    let mut bytes = to_allocvec(&native_record).unwrap();
    let record: NativeDeclarationRecord = from_bytes(&bytes).unwrap();
    let decoded = record.decode(&decoding, &cancel).unwrap();
    assert_eq!(&decoded, declaration);
    assert!(checked(&decoded.function));
    // A legacy record starts with the removed operation's Option discriminant.
    // With None, all bytes after it are identical to this record's payload.
    for legacy_tag in [0, 1] {
        bytes[0] = legacy_tag;
        let error = from_bytes::<NativeDeclarationRecord>(&bytes).err().unwrap();
        assert_eq!(error, postcard::Error::SerdeDeCustom);
    }
    // The semantic projection omits read policy. The executable record must
    // still distinguish the two schemas using identical identity tables.
    let mut changed = schema.clone();
    changed.definition.fields[0]
        .host_policy
        .as_mut()
        .unwrap()
        .readable = false;
    assert!(type_definition_valid(
        &changed.definition,
        &changed.declaration,
        &cancel
    ));
    assert_eq!(changed.definition.semantic(), schema.definition.semantic());
    assert_ne!(&changed, schema);
    let record = TypeDeclarationRecord::encode(&changed, &encoding, &cancel).unwrap();
    let changed_bytes = to_allocvec(&record).unwrap();
    assert_ne!(type_bytes, changed_bytes);
    let record: TypeDeclarationRecord = from_bytes(&changed_bytes).unwrap();
    assert_eq!(record.decode(&decoding, &cancel).unwrap(), changed);
}

#[test]
fn registered_host_fields_require_local_checked_schema_access() {
    let mut module = fixture();
    let player = &module.host_schemas[0].declaration;
    let hp = HostFieldRef::new(player.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let cancel = Default::default();
    module.host_fields.push(hp.clone());
    let mut field_ids = Vec::new();
    module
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
        let field = &mut module.host_schemas[0].definition.fields[0];
        field.host_policy = Some(HostFieldPolicy { readable });
        field.mutable = mutable;
        if readable {
            module.validate_host_fields(&cancel).unwrap();
        } else {
            assert_eq!(module.validate_host_fields(&cancel), invalid);
            let mut unregistered = module.clone();
            unregistered.host_fields.clear();
            unregistered.validate_host_fields(&cancel).unwrap();
        }
    }
    module.host_fields.push(hp);
    assert_eq!(module.validate_host_fields(&cancel), invalid);
    module.host_fields.pop();
    module.validate_host_fields(&cancel).unwrap();

    let mut renamed = module.clone();
    renamed.host_schemas[0].definition.name = "OtherPlayer".into();
    assert_eq!(renamed.validate_host_fields(&cancel), invalid);
    let mut missing = module.clone();
    missing.host_schemas.clear();
    assert_eq!(missing.validate_host_fields(&cancel), invalid);

    let foreign = foreign_player();
    module.host_fields[0] =
        HostFieldRef::new(foreign.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    assert_eq!(module.validate_host_fields(&cancel), invalid);
    module.host_schemas[0].declaration = foreign;
    assert_eq!(module.validate_host_fields(&cancel), invalid);
}

#[test]
fn host_schema_count_is_bounded_even_for_distinct_valid_owners() {
    let cancel = Default::default();
    let mut module = fixture();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    for i in 1..=MAX_NESTED_RECORDS {
        let mut definition = module.host_schemas[0].definition.clone();
        definition.name = format!("Player{i}");
        module.host_schemas.push(TypeDeclaration {
            declaration: root
                .child(DefinitionKind::HostType, &definition.name, 0)
                .unwrap(),
            definition,
        });
    }
    assert_eq!(
        module.validate_host_fields(&cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );
    module.host_schemas.pop();
    module.validate_host_fields(&cancel).unwrap();
}

#[test]
fn host_policy_cannot_authorize_native_defaults_even_without_written_binders() {
    let mut module = fixture();
    let owner = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Service", 0)
        .unwrap();
    let id = owner.child(DefinitionKind::Method, "heal", 0).unwrap();
    let mut method = module.native_declarations.remove(0).function;
    method.implementation = CallableImplementation::Native(id.clone());
    let declaration = NativeDeclaration {
        declaration: id,
        function: method.clone(),
        concrete_result: None,
        callable_requirements: vec![],
    };
    assert_eq!(
        validate_native_declarations(&[declaration], &module.identity, &Default::default()),
        Err(DeclarationValidationError::Invalid)
    );
    let mut contract = TraitDef {
        name: "Service".into(),
        methods: vec![method],
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        conversion_adapter: None,
    };
    let cancel = Default::default();
    assert!(!trait_valid(&contract, &owner, &cancel));
    contract.generic_params.push(GenericParam {
        owner: (&owner).into(),
        position: 0,
    });
    assert!(!trait_valid(&contract, &owner, &cancel));
    contract.methods[0].implementation = CallableImplementation::Required;
    contract.methods[0].host_policy = None;
    assert!(trait_valid(&contract, &owner, &cancel));
}

#[test]
fn host_policy_rejects_invalid_borrow_access_and_immutable_configuration_shapes() {
    let oversized = excessive_sequence(MAX_NESTED_RECORDS + 1);
    let error = from_bytes::<HostCallPolicy>(&oversized).unwrap_err();
    assert_eq!(error, postcard::Error::SerdeDeCustom);
    let module = fixture();
    let original = &module.native_declarations[0].function;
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
    let mut ordinary = module.host_schemas[0].definition.clone();
    ordinary.kind = TypeDefKind::Struct;
    assert!(!aggregate_shape_valid(&ordinary, &Default::default()));
    ordinary.fields[0].host_policy = None;
    assert!(aggregate_shape_valid(&ordinary, &Default::default()));
}

#[test]
fn host_value_methods_confine_loans_to_the_receiver_and_borrowed_text() {
    let mut native = fixture().native_declarations.remove(0);
    let root = DefinitionId::root(native.declaration.module().clone()).unwrap();
    let method = root
        .child(DefinitionKind::Impl, "", 0)
        .unwrap()
        .child(DefinitionKind::Method, "heal", 0)
        .unwrap();
    native.declaration = method.clone();
    native.function.implementation = CallableImplementation::Native(method);
    native.function.signature.params[0].name = "self".into();
    native.function.host_policy = Some(host_value_policy(vec![
        HostPassingStyle::UniqueBorrow,
        HostPassingStyle::Owned,
    ]));
    assert!(host_value_method(&native, |_| false));

    let snapshot = root.child(DefinitionKind::NativeType, "Skill", 0).unwrap();
    for users in [7, 16] {
        let mut wide = native.clone();
        for i in 2..=users {
            wide.function.signature.params.push(Param {
                name: format!("arg{i}"),
                ty: Ty::builtin(BuiltinType::I32),
                mutable: false,
            });
        }
        let policy = wide.function.host_policy.as_mut().unwrap();
        policy.passing.resize(users + 1, HostPassingStyle::Owned);
        assert!(host_value_method(&wide, |_| false));
        wide.function.signature.params[users].ty = Ty::host(foreign_player());
        assert!(!host_value_method(&wide, |_| true));
        wide.function.signature.params[users].ty = Ty::native_object(NominalTy {
            declaration: snapshot.clone(),
            arguments: vec![],
            associated_types: Default::default(),
        });
        assert!(!host_value_method(&wide, |_| false));
        assert!(host_value_method(&wide, |id| id == &snapshot));
        wide.function.host_policy.as_mut().unwrap().passing.pop();
        assert!(!host_value_method(&wide, |_| true));
    }

    let text = Ty::builtin(BuiltinType::String);
    let values = |ty| binding::result(binding::option(Ty::array(Box::new(ty))), text.clone());
    native.function.signature.params[1].ty = text.clone();
    native.function.signature.return_type = values(Ty::builtin(BuiltinType::I64));
    native.function.host_policy = Some(host_value_policy(vec![HostPassingStyle::SharedBorrow; 2]));
    assert!(checked(&native.function) && host_value_method(&native, |_| false));

    let mut forged = native.clone();
    forged.function.host_policy.as_mut().unwrap().passing[0] = HostPassingStyle::Owned;
    assert!(!host_value_method(&forged, |_| false));
    let mut forged = native.clone();
    forged.function.host_policy.as_mut().unwrap().passing[1] = HostPassingStyle::UniqueBorrow;
    assert!(!host_value_method(&forged, |_| false));
    let mut forged = native.clone();
    forged
        .function
        .host_policy
        .as_mut()
        .unwrap()
        .effects
        .may_suspend = true;
    assert!(!host_value_method(&forged, |_| false));
    let mut forged = native.clone();
    forged.function.signature.params[0].ty = Ty::host(foreign_player());
    assert!(!host_value_method(&forged, |_| false));

    for invalid in [
        native.function.signature.params[0].ty.clone(),
        Ty::native_object(NominalTy {
            declaration: binding::future_declaration(),
            arguments: vec![text.clone()],
            associated_types: Default::default(),
        }),
        Ty::enumeration(NominalTy {
            declaration: binding::option_declaration(),
            arguments: vec![],
            associated_types: Default::default(),
        }),
    ] {
        native.function.signature.return_type = values(invalid);
        assert!(!host_value_method(&native, |_| false));
    }
}

#[test]
fn retained_callbacks_require_owned_parameters_and_exact_host_effects_without_loans() {
    let mut native = fixture().native_declarations.remove(0);
    let host = Ty::host(foreign_player());
    let int = Ty::builtin(BuiltinType::I32);
    let callback = |input, output| {
        Ty::new(TyKind::Function {
            params: vec![input],
            result: Box::new(output),
        })
    };
    let policy = host_value_policy(vec![HostPassingStyle::Owned; 2]);
    for handler in [
        callback(host.clone(), int.clone()),
        callback(int.clone(), host.clone()),
    ] {
        native.function.signature.params[0].ty = handler;
        native.function.host_policy = None;
        assert!(requires_host_policy(&native.function));
        assert!(!checked(&native.function));
        native.function.host_policy = Some(policy.clone());
        assert!(checked(&native.function));
        assert!(host_value_function(&native, |_| false));
        assert!(!host_value_method(&native, |_| true));
    }
    let mut bad = native.clone();
    bad.function
        .host_policy
        .as_mut()
        .unwrap()
        .effects
        .may_allocate = false;
    assert!(!host_value_function(&bad, |_| true));
    bad.function.host_policy = Some(policy.clone());
    bad.function.signature.params[1].ty = host.clone();
    for style in [
        HostPassingStyle::Owned,
        HostPassingStyle::SharedBorrow,
        HostPassingStyle::UniqueBorrow,
    ] {
        bad.function.host_policy.as_mut().unwrap().passing[1] = style;
        assert!(!host_value_function(&bad, |_| true));
    }
    let mut bad = native.clone();
    bad.function.signature.return_type = host.clone();
    assert!(!host_value_function(&bad, |_| true));
    for invalid in [
        Ty::array(Box::new(host.clone())),
        binding::option(host.clone()),
        callback(int.clone(), host.clone()),
        Ty::host(native.declaration.clone()),
    ] {
        native.function.signature.params[0].ty = callback(invalid, host.clone());
        assert!(!host_value_function(&native, |_| true));
    }
    native.function.signature.params[0].ty = callback(int.clone(), int);
    assert!(!host_value_function(&native, |_| true));
}

#[test]
fn free_host_loans_require_exact_styles_and_allow_foreign_owners() {
    let mut native = fixture().native_declarations.remove(0);
    native.function.signature.params.swap(0, 1);
    let mut other = native.function.signature.params[1].clone();
    other.ty = Ty::host(foreign_player());
    other.name = "other".into();
    native.function.signature.params.push(other);
    let passing = vec![
        HostPassingStyle::Owned,
        HostPassingStyle::SharedBorrow,
        HostPassingStyle::UniqueBorrow,
    ];
    native.function.host_policy = Some(host_value_policy(passing));
    assert!(host_value_function(&native, |_| false));
    assert!(!host_value_method(&native, |_| false));
    let mut invalid = native.clone();
    invalid.function.host_policy.as_mut().unwrap().passing[2] = HostPassingStyle::Owned;
    assert!(!host_value_function(&invalid, |_| false));
    let mut invalid = native.clone();
    invalid
        .function
        .host_policy
        .as_mut()
        .unwrap()
        .effects
        .may_suspend = true;
    assert!(!host_value_function(&invalid, |_| false));
    native.function.signature.return_type = Ty::host(foreign_player());
    assert!(!host_value_function(&native, |_| false));
}
