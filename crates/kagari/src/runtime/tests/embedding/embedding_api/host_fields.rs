use crate::{
    program::Program,
    runtime::{Runtime, tests::embedding::native_program::ProgramFixture},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{
    artifact::KbcArtifact,
    instruction::{
        BytecodeInstruction, CallTarget, ConstantId, ConstantOperand, HostFieldId, NativeImportId,
        Slot,
    },
    module::{
        BytecodeFunction, BytecodeModule, FunctionMetadata, FunctionRecord, InstructionOrigin,
        RootSlotLayout,
    },
    program::ModuleRef,
};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{
        FieldDef, TypeDeclaration,
        callable::CallableImplementation,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects,
            HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    exports::ProgramExports,
    ids::FunctionRef,
    native_import::NativeImport,
};
use kagari_runtime::{
    error::RuntimeErrorKind,
    host::{
        HostError, HostObjectId, HostSchemaEpoch,
        fields::{HostFieldBinding, PreparedHostFieldWrite},
    },
    module::entry::ProgramEntry,
    native::{
        builder::ModuleBuilder, catalog::DeclarationCatalog, declarations::FunctionDecl, host,
        module::NativeModule,
    },
    value::view::ValueView,
};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::sync::{Arc, Mutex};

const PLAYER: HostObjectId = HostObjectId(1);

struct PlayerState {
    hp: i32,
    calls: Vec<&'static str>,
}

fn player_module(state: &Arc<Mutex<PlayerState>>, writable: bool) -> NativeModule {
    let mut builder = ModuleBuilder::new("game", &DeclarationCatalog::default()).unwrap();
    let mut player = builder.define_type("Player").unwrap();
    player
        .external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        })
        .unwrap();
    player
        .field(FieldDef {
            name: "hp".into(),
            ty: Ty::builtin(BuiltinType::I32),
            visibility: Visibility::Public,
            mutable: writable,
            host_policy: Some(HostFieldPolicy { readable: true }),
        })
        .unwrap();
    let player = player.finish().unwrap();
    let field = builder.define_host_field(player.clone(), "hp").unwrap();
    let read = state.clone();
    let mut binding = HostFieldBinding::new(move |_, root| {
        assert_eq!(root.object_id(), PLAYER);
        let mut state = read.lock().unwrap();
        state.calls.push("get");
        Ok(ValueView::from(state.hp))
    });
    if writable {
        let write = state.clone();
        binding = binding.with_setter(move |_, root, value| {
            assert_eq!(root.object_id(), PLAYER);
            write.lock().unwrap().calls.push("prepare");
            let next = value.as_i32().unwrap();
            let write = write.clone();
            Ok(PreparedHostFieldWrite::new(move || {
                let mut state = write.lock().unwrap();
                state.hp = next;
                state.calls.push("commit");
            }))
        });
    }
    let foreign = DefinitionId::root(ModuleIdentity::root("foreign"))
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap()
        .child(DefinitionKind::Field, "hp", 0)
        .unwrap();
    let error = builder
        .bind_host_field(&HostFieldRef::new(foreign).unwrap(), binding.clone())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error.to_string().contains("not declared by this module"),
        "{error}"
    );
    builder.bind_host_field(&field, binding).unwrap();

    let make_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let make = builder
        .define_function(
            FunctionDecl::new("player")
                .returns(player.apply([]).unwrap())
                .host_policy(make_policy.clone()),
        )
        .unwrap();
    let state = state.clone();
    builder
        .bind(
            make,
            host::callback(make_policy, move |cx, _| {
                state.lock().unwrap().calls.push("player");
                let root = cx.runtime().host().root(PLAYER).unwrap();
                let value = cx.runtime_mut().host_root_value(root).unwrap();
                cx.import(&value)
                    .map_err(|error| HostError::new(error.to_string()))
            }),
        )
        .unwrap();
    builder.finish().unwrap()
}

fn exchange_artifact(provider: &NativeModule) -> KbcArtifact {
    let module = provider.to_declaration();
    let make = module.native_declarations().unwrap().remove(0);
    let CallableImplementation::Native(binding) = &make.function.implementation else {
        panic!("native player factory")
    };
    let import = NativeImport {
        receiver_access: None,
        result_adapter: None,
        instance: ConcreteFunctionIdentity {
            generated: None,
            declaration: make.declaration.clone(),
            arguments: vec![],
        },
        binding: binding.clone(),
        signature: Signature {
            params: vec![],
            result: make.function.signature.return_type.clone(),
        },
        requirements: vec![],
        callables: vec![],
    };
    let field = module.host_fields[0].clone();
    let schema = TypeDeclaration {
        declaration: field.owner().clone(),
        definition: module.types[0].clone(),
    };
    let identity = ModuleIdentity::single_file("exchange.kgr");
    let main = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, "main", 0)
        .unwrap();
    let instance = ConcreteFunctionIdentity {
        generated: None,
        declaration: main.clone(),
        arguments: vec![],
    };
    let id = FunctionRef::new(0);
    let receiver = Slot::new(0);
    let value = Slot::new(1);
    let field_id = HostFieldId::new(0);
    let instructions = vec![
        BytecodeInstruction::Call {
            dst: Some(receiver),
            callee: CallTarget::Native(NativeImportId::new(0)),
            args: vec![],
        },
        BytecodeInstruction::LoadConst {
            dst: value,
            constant: ConstantId::new(0),
        },
        BytecodeInstruction::HostSetField {
            receiver,
            field: field_id,
            value,
        },
        BytecodeInstruction::HostGetField {
            dst: value,
            receiver,
            field: field_id,
        },
        BytecodeInstruction::Return(Some(value)),
    ];
    let slots = vec![ValueType::HostHandle, ValueType::I32];
    let mut metadata = FunctionMetadata {
        roots: RootSlotLayout::from_types(&slots),
        return_type: ValueType::I32,
        slots,
        origins: (0..instructions.len())
            .map(|instruction| InstructionOrigin {
                span: Default::default(),
                line: None,
                column: None,
                instruction,
            })
            .collect(),
        ..Default::default()
    };
    let i32_ty = Ty::builtin(BuiltinType::I32);
    metadata.semantic.result = Some(i32_ty.clone());
    metadata
        .semantic
        .slots
        .extend([(0, Ty::host(schema.declaration.clone())), (1, i32_ty)]);
    KbcArtifact::from_program(
        ProgramFixture {
            exports: ProgramExports {
                entry: Some(main),
                ..Default::default()
            },
            root: ModuleRef::new(0),
            modules: vec![
                BytecodeModule {
                    dependencies: vec![ModuleRef::new(1)],
                    external_types: vec![schema.clone()],
                    host_fields: vec![field],
                    native_imports: vec![import],
                    identity,
                    source_name: "exchange.kgr".into(),
                    constants: vec![ConstantOperand::I32(42)],
                    types: vec![ValueType::HostHandle, ValueType::I32],
                    function_table: vec![FunctionRecord {
                        id,
                        identity: Some(instance.clone()),
                        name: "main".into(),
                        params: vec![],
                        return_type: ValueType::I32,
                        effects: metadata.effects,
                    }],
                    functions: vec![BytecodeFunction {
                        id,
                        identity: Some(instance),
                        name: "main".into(),
                        parameter_count: 0,
                        slot_count: 2,
                        metadata,
                        instructions,
                    }],
                    ..Default::default()
                },
                BytecodeModule {
                    identity: module.identity.clone(),
                    source_name: "native:game".into(),
                    external_types: vec![schema],
                    named_declarations: vec![NamedDeclaration {
                        declaration: make.declaration.clone(),
                        visibility: Visibility::Public,
                        ambiguous_local_body: None,
                        contract: NamedContract::Function(make.function.clone()),
                    }],
                    native_declarations: vec![make.clone()],
                    public_items: vec![
                        PublicItem::Type(module.types[0].clone()),
                        PublicItem::Function(make.function),
                    ],
                    ..Default::default()
                },
            ],
        }
        .build(),
        Default::default(),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn structured_host_field_round_trip_writes_and_reads_the_installed_state() {
    let state = Arc::new(Mutex::new(PlayerState {
        hp: 10,
        calls: vec![],
    }));
    let provider = player_module(&state, true);
    let bytes = exchange_artifact(&provider).to_bytes().unwrap();
    let program = Program::from_artifact(
        KbcArtifact::from_bytes(&bytes).unwrap(),
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(program.bytecode().source_package().is_none());

    let mut wrong = Runtime::default();
    player_module(&state, false).install(&mut wrong).unwrap();
    let before = wrong.modules().loaded_count();
    let error = wrong
        .load_program(&program, Default::default())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error
            .to_string()
            .contains("external type dependency lacks its exact installed contract"),
        "{error}"
    );
    assert_eq!(wrong.modules().loaded_count(), before);
    assert!(state.lock().unwrap().calls.is_empty());

    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    let ty = runtime.types().get_by_name("game::Player").unwrap().id;
    runtime
        .register_host_root(PLAYER, ty, HostSchemaEpoch::new(0))
        .unwrap();
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    assert!(state.lock().unwrap().calls.is_empty());
    let report = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &Default::default())
        .unwrap();
    assert_eq!(report.return_value.as_i32(), Some(42));
    let state = state.lock().unwrap();
    assert_eq!(state.hp, 42);
    assert_eq!(state.calls, ["player", "prepare", "commit", "get"]);
}
