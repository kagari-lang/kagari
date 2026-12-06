use crate::{
    declarations::{
        FieldDef, FnDecl, NativeDeclaration, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
            HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        module::ModuleDecl,
        path::{
            HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration,
            HostVirtualSegmentDeclaration, NativePathOperation, NativePathOperationKind,
        },
        verify::{
            DeclarationValidationError, aggregate_shape_valid, function_valid,
            validate_native_declarations,
        },
        wire::{declarations::TypeDefRecord, signature::FnDeclRecord},
    },
    decode_limits::MAX_NESTED_RECORDS,
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::{
    DefinitionKind, ModuleIdentity, references::DefinitionReferenceError,
    wire::PortableDefinitionTable,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, validation::Parameters},
    visibility::Visibility,
};
use std::slice;

fn fixture() -> ModuleDecl {
    let mut module = ModuleDecl::new(ModuleIdentity::single_file("host_policy"));
    module.types.push(TypeDef {
        name: "Player".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: PathAccess::ReadWrite,
        }),
        generic_params: vec![],
        bounds: vec![],
        variants: vec![],
        fields: vec![FieldDef {
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access: PathAccess::ReadWrite,
            }),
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

fn checked(function: &FnDecl) -> bool {
    let CallableImplementation::Native(id) = &function.implementation else {
        return false;
    };
    function_valid(function, id, &Parameters::new(), None, &Default::default())
        && validate_native_declarations(
            slice::from_ref(&NativeDeclaration {
                path_operation: None,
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
    let type_record = TypeDefRecord::encode(&module.types[0], &encoding, &cancel).unwrap();
    let function_record = FnDeclRecord::encode(&module.functions[0], &encoding, &cancel).unwrap();
    let bytes = DefaultOptions::new()
        .serialize(&(encoding.table.clone(), type_record, function_record))
        .unwrap();
    let (table, type_record, function_record): (
        PortableDefinitionTable,
        TypeDefRecord,
        FnDeclRecord,
    ) = DefaultOptions::new().deserialize(&bytes).unwrap();
    let decoding = table.decode().unwrap();
    let ty = type_record.decode(&decoding, &cancel).unwrap();
    let function = function_record.decode(&decoding, &cancel).unwrap();
    assert_eq!(ty, module.types[0]);
    assert_eq!(function, module.functions[0]);
    assert!(checked(&function));
    let mut changed = module.clone();
    changed.types[0].fields[0]
        .host_policy
        .as_mut()
        .unwrap()
        .readable = false;
    assert!(!aggregate_shape_valid(&changed.types[0], &cancel));
    assert_ne!(
        changed.compiler_input_bytes(&cancel).unwrap(),
        module.compiler_input_bytes(&cancel).unwrap()
    );
}

#[test]
fn explicit_call_contract_uses_segment_order_and_checks_the_writable_leaf() {
    let mut module = fixture();
    let player = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let heal = module.definition(DefinitionKind::Function, "heal").unwrap();
    let hp = player.child(DefinitionKind::Field, "hp", 0).unwrap();
    let index = |slot, ty| {
        HostPathSegmentDeclaration::Index(HostIndexSegmentDeclaration {
            slot,
            collection: Ty::host(player.clone()),
            result: Ty::host(player.clone()),
            index: Ty::builtin(ty),
            access: PathAccess::ReadWrite,
        })
    };
    let path = HostPathDeclaration {
        root: player.clone(),
        access: PathAccess::ReadWrite,
        schema_epoch: 7,
        segments: vec![
            index(1, BuiltinType::String),
            index(0, BuiltinType::U64),
            HostPathSegmentDeclaration::Field(hp),
        ],
    };
    let function = &mut module.functions[0];
    function.signature.params.splice(
        1..1,
        [("key", BuiltinType::String), ("position", BuiltinType::U64)].map(|(name, ty)| Param {
            name: name.into(),
            ty: Ty::builtin(ty),
            mutable: false,
        }),
    );
    function.host_policy.as_mut().unwrap().passing = vec![HostPassingStyle::Owned; 4];
    module.path_operations.insert(
        heal,
        NativePathOperation {
            kind: NativePathOperationKind::Add,
            path: path.clone(),
        },
    );
    assert!(module.validate(&|_| None).is_err());
    module.paths.push(path);
    let cancel = Default::default();
    let bytes = module.compiler_input_bytes(&cancel).unwrap();
    let mut omitted = module.clone();
    omitted.path_operations.clear();
    assert_ne!(bytes, omitted.compiler_input_bytes(&cancel).unwrap());
    module.validate(&|_| None).unwrap();
    let declaration = module.native_declarations().unwrap().pop().unwrap();
    let schemas = [TypeDeclaration {
        declaration: player.clone(),
        definition: module.types[0].clone(),
    }];
    let check = |decl: &NativeDeclaration| decl.validate_path_operation(&schemas);
    check(&declaration).unwrap();
    let invalid = Err(DefinitionReferenceError::InvalidContract);
    let mut absent_field = declaration.clone();
    *absent_field
        .path_operation
        .as_mut()
        .unwrap()
        .path
        .segments
        .last_mut()
        .unwrap() = HostPathSegmentDeclaration::Field(
        player.child(DefinitionKind::Field, "unbacked", 0).unwrap(),
    );
    assert_eq!(check(&absent_field), invalid);
    let mut wrong = declaration.clone();
    wrong.function.signature.params.swap(1, 2);
    assert_eq!(check(&wrong), invalid);
    let mut wrong = declaration.clone();
    wrong
        .function
        .host_policy
        .as_mut()
        .unwrap()
        .effects
        .may_mutate_host_state = false;
    assert_eq!(check(&wrong), invalid);
    let mut wrong = declaration.clone();
    wrong.function.host_policy.as_mut().unwrap().passing[0] = HostPassingStyle::UniqueBorrow;
    assert_eq!(check(&wrong), invalid);
    let mut wrong = declaration.clone();
    wrong.function.signature.return_type = Ty::builtin(BuiltinType::I64);
    wrong.function.signature.params[3].ty = wrong.function.signature.return_type.clone();
    assert_eq!(check(&wrong), invalid);
    let mut wrong = declaration.clone();
    wrong.path_operation.as_mut().unwrap().path.access = PathAccess::ReadOnly;
    assert_eq!(check(&wrong), invalid);
    let mut set = declaration.clone();
    set.path_operation.as_mut().unwrap().kind = NativePathOperationKind::Set;
    assert_eq!(check(&set), invalid);
    set.function.signature.return_type = Ty::builtin(BuiltinType::Unit);
    check(&set).unwrap();
    let mut string_leaf = schemas;
    string_leaf[0].definition.fields[0].ty = Ty::builtin(BuiltinType::String);
    let mut concat = declaration;
    concat.function.signature.params[3].ty = Ty::builtin(BuiltinType::String);
    concat.function.signature.return_type = Ty::builtin(BuiltinType::String);
    assert_eq!(concat.validate_path_operation(&string_leaf), invalid);
}

#[test]
fn whole_path_write_traverses_only_a_readable_object_val() {
    let module = fixture();
    let player = module
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let mut schema = TypeDeclaration {
        declaration: player.clone(),
        definition: module.types[0].clone(),
    };
    let hp =
        HostPathSegmentDeclaration::Field(player.child(DefinitionKind::Field, "hp", 0).unwrap());
    let baseline = HostPathSegmentDeclaration::Field(
        player.child(DefinitionKind::Field, "baseline", 0).unwrap(),
    );
    let object = Ty::host(player.clone());
    let scalar = Ty::builtin(BuiltinType::I32);
    schema.definition.fields.push(FieldDef {
        name: "baseline".into(),
        ty: object.clone(),
        visibility: Visibility::Public,
        mutable: false,
        host_policy: Some(HostFieldPolicy {
            readable: true,
            path_access: PathAccess::ReadOnly,
        }),
    });
    let check = |schema: &TypeDeclaration, segments, writable| {
        let mut path = HostPathDeclaration {
            root: player.clone(),
            segments,
            access: PathAccess::ReadOnly,
            schema_epoch: 0,
        };
        let mut contract = path.contract(slice::from_ref(schema)).unwrap();
        let read = contract.fingerprint().unwrap();
        contract.access = PathAccess::ReadWrite;
        path.access = PathAccess::ReadWrite;
        let resolved = path.contract(slice::from_ref(schema));
        if writable {
            assert_eq!(resolved.unwrap(), contract);
            assert_ne!(contract.fingerprint().unwrap(), read);
        } else {
            assert_eq!(resolved, Err(DefinitionReferenceError::InvalidContract));
            assert_eq!(
                contract.fingerprint(),
                Err(DefinitionReferenceError::InvalidContract)
            );
        }
    };
    let nested = vec![baseline.clone(), hp.clone()];
    check(&schema, nested.clone(), true);
    check(&schema, vec![baseline.clone()], false);
    for prefix in [
        HostPathSegmentDeclaration::Virtual(HostVirtualSegmentDeclaration {
            name: "baseline".into(),
            result: object.clone(),
            access: PathAccess::ReadOnly,
        }),
        HostPathSegmentDeclaration::Index(HostIndexSegmentDeclaration {
            slot: 0,
            collection: object.clone(),
            index: scalar.clone(),
            result: object,
            access: PathAccess::ReadOnly,
        }),
    ] {
        check(&schema, vec![prefix, hp.clone()], false);
    }
    // A host-imposed read cap on a `var` is not the `val` traversal exception.
    schema.definition.fields[1].mutable = true;
    check(&schema, nested.clone(), false);
    schema.definition.fields[1].mutable = false;
    let hp = &mut schema.definition.fields[0];
    hp.mutable = false;
    hp.host_policy.as_mut().unwrap().path_access = PathAccess::ReadOnly;
    check(&schema, nested, false);
    schema.definition.fields[1].ty = scalar.clone();
    check(
        &schema,
        vec![
            baseline,
            HostPathSegmentDeclaration::Virtual(HostVirtualSegmentDeclaration {
                name: "value".into(),
                result: scalar,
                access: PathAccess::ReadWrite,
            }),
        ],
        false,
    );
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
