//! Cold nominal schemas and explicit trait contracts use common declarations and KBC.
use crate::tests::support::bytecode::load_bytecode;
use crate::{authored_standard, test_library};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{artifact::KbcArtifact, program::BytecodeProgram};
use kagari_exec::declarations::{
    FieldDef, FnDecl, TypeDef, TypeDefKind,
    callable::{CallableImplementation, MethodPolicy},
    fingerprint,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
        HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
    },
    module::{ImplDecl, ModuleDecl},
};
use kagari_runtime::{
    Runtime,
    error::{RuntimeError, RuntimeErrorKind, reason::ErrorReason},
    host::{HostCallContext, HostError},
    metadata::TypeKind,
    native::{
        builder::ModuleBuilder, declarations::MethodDecl, host, module::NativeModule, types::Type,
    },
    value::view::ValueView,
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use std::collections::BTreeMap;

fn field(name: &str, ty: Ty, writable: bool) -> FieldDef {
    FieldDef {
        name: name.into(),
        ty,
        visibility: Visibility::Public,
        mutable: writable,
        host_policy: Some(HostFieldPolicy {
            readable: true,
            path_access: if writable {
                PathAccess::ReadWrite
            } else {
                PathAccess::ReadOnly
            },
        }),
    }
}

fn policy() -> HostTypePolicy {
    HostTypePolicy {
        ownership: HostTypeOwnership::HostRoot,
        reflection: HostReflectionPolicy::Metadata,
        path_access: PathAccess::ReadWrite,
    }
}

fn add_score_policy() -> HostCallPolicy {
    HostCallPolicy {
        passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
        effects: HostFunctionEffects {
            may_mutate_host_state: true,
            ..Default::default()
        },
    }
}

fn declarations() -> ModuleDecl {
    let mut module = ModuleDecl::new(ModuleIdentity::root("model"));
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let player = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let team = root.child(DefinitionKind::HostType, "Team", 0).unwrap();
    module.types = vec![
        TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(policy()),
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields: vec![
                field("team", Ty::host(team), false),
                field("score", Ty::builtin(BuiltinType::I32), true),
            ],
        },
        TypeDef {
            name: "Team".into(),
            kind: TypeDefKind::Host(policy()),
            generic_params: vec![],
            bounds: vec![],
            variants: vec![],
            fields: vec![field(
                "members",
                Ty::array(Box::new(Ty::host(player.clone()))),
                false,
            )],
        },
    ];
    let owner = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let method = owner.child(DefinitionKind::Method, "add_score", 0).unwrap();
    module.implementations.push(ImplDecl {
        generic_params: vec![],
        bounds: vec![],
        trait_type: None,
        for_type: Ty::host(player.clone()),
        methods: vec![FnDecl {
            implementation: CallableImplementation::Native(method.clone()),
            method_policy: MethodPolicy::default(),
            host_policy: Some(add_score_policy()),
            signature: FnSignatureCore {
                name: "add_score".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![
                    Param {
                        name: "self".into(),
                        ty: Ty::host(player),
                        mutable: false,
                    },
                    Param {
                        name: "amount".into(),
                        ty: Ty::builtin(BuiltinType::I32),
                        mutable: false,
                    },
                ],
                return_type: Ty::enumeration(NominalTy {
                    declaration: binding::result_declaration(),
                    arguments: vec![
                        Ty::builtin(BuiltinType::I32),
                        Ty::builtin(BuiltinType::String),
                    ],
                    associated_types: BTreeMap::new(),
                }),
            },
        }],
    });
    module.documentation.insert(method, "Add score.".into());
    module
}

fn bound(declarations: ModuleDecl, policy: HostCallPolicy) -> Result<NativeModule, RuntimeError> {
    let mut builder =
        ModuleBuilder::from_declaration(declarations, test_library::catalog(), BTreeMap::new())?;
    let method = builder.declared_method(0, "add_score")?;
    assert!(builder.declared_method(1, "add_score").is_err());
    assert!(builder.declared_method(0, "missing").is_err());
    builder.bind(
        method,
        host::callback(
            policy,
            |_: &mut HostCallContext<'_>,
             _: &[ValueView<'_>]|
             -> Result<ValueView<'_>, HostError> {
                panic!("metadata linking cannot invoke callbacks")
            },
        ),
    )?;
    builder.finish()
}

fn program(module: &NativeModule, provider: &str, text: &str) -> BytecodeProgram {
    let mut bytecode = authored_standard::compile_with(
        "offline-types.kgr",
        text,
        false,
        &[(module, provider)],
        &Default::default(),
    )
    .into_unverified();
    // This fixture compares cold loader contracts, not source-package attachment evidence.
    bytecode.update_evidence.source_manifest = None;
    let artifact =
        KbcArtifact::from_program(bytecode, Default::default(), &Default::default()).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    decoded.program
}

fn providers(model: NativeModule) -> Vec<NativeModule> {
    vec![model]
}

fn install(modules: &[NativeModule]) -> Runtime {
    let mut runtime = authored_standard::STANDARD.runtime(Default::default());
    NativeModule::install_all(modules, &mut runtime).unwrap();
    runtime
}

fn assert_load_rejected(
    runtime: &mut Runtime,
    label: &str,
    program: BytecodeProgram,
    expected: &str,
) {
    let error = load_bytecode(runtime, label, program).unwrap_err();
    assert_eq!(
        error.reason(),
        &ErrorReason::ModuleValidation(expected.into())
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
}

fn trait_module(implementation: Option<HostPassingStyle>) -> NativeModule {
    let mut module = ModuleBuilder::new("model", test_library::catalog()).unwrap();
    let mut counter = module.define_type("Counter").unwrap();
    counter.external(policy()).unwrap();
    let counter = counter.finish().unwrap();
    let mut readable = module.define_trait("Readable").unwrap();
    readable
        .define_method(MethodDecl::instance("get").returns(Type::i32()))
        .unwrap();
    let readable = readable.finish().unwrap();
    if let Some(passing) = implementation {
        module
            .implement(counter, |group| {
                group.trait_impl(readable.apply([])?, |methods| {
                    let method_policy = HostCallPolicy {
                        passing: vec![passing],
                        effects: Default::default(),
                    };
                    methods.host_policy("get", method_policy.clone())?;
                    methods.bind(
                        "get",
                        host::callback(
                            method_policy,
                            |_: &mut HostCallContext<'_>, _: &[ValueView<'_>]| {
                                Ok(ValueView::from(1i32))
                            },
                        ),
                    )
                })
            })
            .unwrap();
    }
    module.finish().unwrap()
}

#[test]
fn host_trait_table_requires_bound_method_callbacks_before_linking() {
    let module = trait_module(Some(HostPassingStyle::SharedBorrow));
    let contract = module.to_declaration();
    let unbound =
        ModuleBuilder::from_declaration(contract.clone(), test_library::catalog(), BTreeMap::new())
            .unwrap();
    assert_eq!(
        unbound.finish().unwrap_err().reason(),
        &ErrorReason::MetadataConflict("missing native implementation binding".into())
    );
    let modules = providers(module);
    let program = program(
        &modules[0],
        include_str!("../../../tests/fixtures/runtime_boundary/host-trait-provider.kgr"),
        include_str!("../../../tests/fixtures/runtime_boundary/host-trait-client.kgr"),
    );
    let mut missing = install(&providers(trait_module(None)));
    assert_load_rejected(
        &mut missing,
        "trait",
        program.clone(),
        "native declaration is not installed",
    );
    let mut mismatched = install(&providers(trait_module(Some(
        HostPassingStyle::UniqueBorrow,
    ))));
    assert_load_rejected(
        &mut mismatched,
        "trait",
        program.clone(),
        "native declaration differs from its installed contract",
    );
    load_bytecode(&mut install(&modules), "trait", program).unwrap();
}

#[test]
fn offline_members_generate_runtime_metadata_and_resolve_mutual_references() {
    let declaration = declarations();
    let module = bound(declaration.clone(), add_score_policy()).unwrap();
    let player_id = declaration
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let modules = providers(module);
    let mut runtime = install(&modules);
    let player = runtime.types().get_by_name("model::Player").unwrap();
    let team = runtime.types().get_by_name("model::Team").unwrap();
    assert_eq!(player.fields[0].ty, team.id);
    assert_eq!(
        runtime.types().get(player.fields[1].ty).unwrap().name,
        "i32"
    );
    assert_eq!(player.methods[0].params[0].ty, player.id);
    assert_eq!(player.methods[0].params[1].ty, player.fields[1].ty);
    assert_eq!(
        runtime
            .types()
            .get(player.methods[0].return_type)
            .unwrap()
            .kind,
        TypeKind::Enum
    );
    let cancel = Default::default();
    assert_eq!(
        player.fields[1].abi_fingerprint.0,
        fingerprint::field(
            &player_id,
            &declaration.types[0],
            1,
            &Ty::builtin(BuiltinType::I32),
            &cancel
        )
        .unwrap()
    );
    let program = program(
        &modules[0],
        include_str!("../../../tests/fixtures/runtime_boundary/host-method-provider.kgr"),
        include_str!("../../../tests/fixtures/runtime_boundary/host-method-client.kgr"),
    );
    load_bytecode(&mut runtime, "mutual", program).unwrap();
}

#[test]
fn unresolved_members_and_duplicate_batches_publish_no_metadata() {
    let original = declarations();
    for change in 0..3 {
        let mut module = original.clone();
        match change {
            0 => {
                module.types.pop();
            }
            1 => module.types.push(module.types[0].clone()),
            _ => {
                let duplicate = module.types[1].fields[0].clone();
                module.types[1].fields.push(duplicate);
            }
        }
        assert!(bound(module, add_score_policy()).is_err());
    }
    let valid = bound(original, add_score_policy()).unwrap();
    let mut runtime = install(&providers(valid.clone()));
    let before = runtime.types().len();
    assert_eq!(
        valid.install(&mut runtime).unwrap_err().kind(),
        RuntimeErrorKind::MetadataConflict
    );
    assert_eq!(runtime.types().len(), before);
    assert!(runtime.types().get_by_name("model::Player").is_some());
    assert!(runtime.types().get_by_name("model::Team").is_some());
}

#[test]
fn type_contract_changes_reject_artifacts_before_publication_but_documentation_does_not() {
    let original = declarations();
    let module = bound(original.clone(), add_score_policy()).unwrap();
    let modules = providers(module);
    let mut runtime = install(&modules);
    let source = include_str!("../../../tests/fixtures/runtime_boundary/host-method-client.kgr");
    let provider =
        include_str!("../../../tests/fixtures/runtime_boundary/host-method-provider.kgr");
    let baseline = program(&modules[0], provider, source);
    for change in 0..4 {
        let mut changed = original.clone();
        match change {
            0 => changed.types[0].fields[1].ty = Ty::builtin(BuiltinType::I64),
            1 => {
                changed.types[0].fields[1].mutable = false;
                changed.types[0].fields[1]
                    .host_policy
                    .as_mut()
                    .unwrap()
                    .path_access = PathAccess::ReadOnly;
            }
            2 => {
                changed.implementations[0].methods[0]
                    .host_policy
                    .as_mut()
                    .unwrap()
                    .passing[0] = HostPassingStyle::SharedBorrow
            }
            _ => {
                changed.implementations[0].methods[0]
                    .host_policy
                    .as_mut()
                    .unwrap()
                    .effects
                    .may_mutate_host_state = false
            }
        }
        // Each candidate is independently valid and has matching local callbacks;
        // rejection therefore checks the already installed contract, not bad syntax.
        let candidate_policy = changed.implementations[0].methods[0]
            .host_policy
            .clone()
            .unwrap();
        let candidate = bound(changed, candidate_policy).unwrap();
        let changed_source = match change {
            0 => provider.replace("score: i32", "score: i64"),
            1 => provider.replace("var score", "val score"),
            _ => provider.to_owned(),
        };
        let expected = match change {
            0 | 1 => "registered value schema differs from its installed contract",
            _ => "native declaration differs from its installed contract",
        };
        assert_load_rejected(
            &mut runtime,
            "types",
            program(&candidate, &changed_source, source),
            expected,
        );
    }
    let mut documented = original;
    let root = DefinitionId::root(documented.identity.clone()).unwrap();
    let player = documented
        .definition(DefinitionKind::HostType, "Player")
        .unwrap();
    let field = player.child(DefinitionKind::Field, "team", 0).unwrap();
    let owner = documented.implementation_id(0).unwrap();
    let method = ModuleDecl::method_id(&owner, "add_score").unwrap();
    for id in [root, player, field, method] {
        documented.documentation.insert(id, "Updated docs.".into());
    }

    let documented = bound(documented, add_score_policy()).unwrap();
    let documented = program(&documented, provider, source);
    assert!(baseline.update_evidence.source_manifest.is_none());
    assert!(documented.update_evidence.source_manifest.is_none());
    let bytes = |program: BytecodeProgram| {
        KbcArtifact::from_program(program, Default::default(), &Default::default())
            .unwrap()
            .to_bytes()
            .unwrap()
    };
    assert!(bytes(baseline) == bytes(documented.clone()));
    load_bytecode(&mut runtime, "types", documented).unwrap();
}
