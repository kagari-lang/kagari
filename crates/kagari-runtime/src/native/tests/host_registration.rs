//! Host registration uses shared declarations, explicit callbacks and atomic installation.
use crate::test_support as support;
#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;

use crate::{
    Runtime,
    error::RuntimeErrorKind,
    host::{
        HostCallContext, HostError, HostObjectId, HostSchemaEpoch,
        fields::{HostFieldBinding, PreparedHostFieldWrite},
    },
    metadata::{AbiFingerprint, TypeKind},
    module::VerifiedProgram,
    native::{
        binding::{Codec, NativeBinding},
        builder::ModuleBuilder,
        declarations::{FunctionDecl, MethodDecl},
        host,
        types::{Type, TypeRef},
    },
    value::{
        carriers::RootedValue, host_values::HostRootObject, kind::ObjectKind, view::ValueView,
    },
};
use kagari_base::identity::DefinitionKind;
use kagari_bytecode::{program::verify_program, verifier::BytecodeVerificationError};
use kagari_exec::declarations::{
    FieldDef, fingerprint,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
        HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, Ordering},
};
use support::native::{invoke::invoke, program::free_function_program};

fn player(module: &mut ModuleBuilder, reflection: HostReflectionPolicy, field: bool) -> TypeRef {
    let mut player = module.define_type("Player").unwrap();
    player
        .external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection,
        })
        .unwrap();
    if field {
        player
            .field(FieldDef {
                name: "hp".into(),
                ty: Ty::builtin(BuiltinType::I32),
                visibility: Visibility::Public,
                mutable: true,
                host_policy: Some(HostFieldPolicy { readable: true }),
            })
            .unwrap();
    }
    player.finish().unwrap()
}

fn root(runtime: &mut Runtime) -> RootedValue {
    let ty = runtime.types().get_by_name("game::Player").unwrap().id;
    let root = runtime
        .register_host_root(HostObjectId(1), ty, HostSchemaEpoch::new(0))
        .unwrap();
    runtime.host_root_value(root).unwrap()
}

#[test]
fn callback_context_releases_borrows_after_result_type_failure() {
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    let player = player(&mut module, HostReflectionPolicy::Hidden, false);
    let function_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let function = module
        .define_function(
            FunctionDecl::new("heal")
                .returns(player.apply([]).unwrap())
                .host_policy(function_policy.clone()),
        )
        .unwrap();
    module
        .bind(
            function,
            host::callback(
                function_policy,
                |context: &mut HostCallContext<'_>, _: &[ValueView<'_>]| {
                    let ty = context
                        .runtime()
                        .types()
                        .get_by_name("game::Player")
                        .unwrap()
                        .id;
                    context
                        .borrows()
                        .borrow_unique(HostObjectId(1), ty)
                        .unwrap();
                    Ok(ValueView::unit())
                },
            ),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let program = free_function_program(&module.to_declaration());
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    drop(root(&mut runtime));
    let loaded_program = load_bytecode(&mut runtime, "borrow-result", program).unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    let baseline = runtime.gc_stats().root_registrations;
    assert_eq!(
        invoke(&mut runtime, &loaded, 0, &[]).unwrap_err().kind(),
        RuntimeErrorKind::HostCallFailure
    );
    let ty = runtime.types().get_by_name("game::Player").unwrap().id;
    let resources = runtime.host_scope(&[]).unwrap();
    resources
        .borrows()
        .borrow_unique(HostObjectId(1), ty)
        .unwrap();
    assert_eq!(resources.runtime().gc_stats().root_registrations, baseline);
}

#[test]
fn registers_host_function_metadata_and_invokes_handler() {
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    let player = player(&mut module, HostReflectionPolicy::Hidden, false);
    let policy = HostCallPolicy {
        passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
        effects: HostFunctionEffects {
            may_mutate_host_state: true,
            may_trap: true,
            ..Default::default()
        },
    };
    let function = module
        .define_function(
            FunctionDecl::new("heal")
                .parameter("player", player.apply([]).unwrap())
                .parameter("hp", Type::i32())
                .returns(Type::i32())
                .host_policy(policy.clone()),
        )
        .unwrap();
    module
        .bind(
            function,
            host::callback(
                policy.clone(),
                |_: &mut HostCallContext<'_>, args: &[ValueView<'_>]| match args {
                    [root, hp] if root.kind() == Some(ObjectKind::HostRoot) => hp
                        .as_i32()
                        .map(ValueView::from)
                        .ok_or_else(|| HostError::new("expected i32")),
                    _ => Err(HostError::new("game::heal expects host root and i32")),
                },
            ),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let program = free_function_program(&module.to_declaration());
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    let root = root(&mut runtime);
    let loaded_program = load_bytecode(&mut runtime, "heal", program).unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    let registered = &loaded.bytecode.native_declarations[0];
    assert_eq!(registered.function.signature.name, "heal");
    assert_eq!(registered.function.host_policy.as_ref(), Some(&policy));
    let identity = &loaded.bytecode.native_imports[0].instance.declaration;
    assert_eq!(identity.module().package().as_str(), "game");
    assert_eq!(identity.name(), Some("heal"));
    let baseline = runtime.collected_gc_stats().root_registrations;
    assert_eq!(
        invoke(&mut runtime, &loaded, 0, &[root, RootedValue::from(7)])
            .unwrap()
            .as_i32(),
        Some(7)
    );
    assert_eq!(
        runtime.collected_gc_stats().root_registrations,
        baseline - 1
    );
}

#[test]
fn host_bounce_requires_a_policy_on_both_the_binding_and_the_executable() {
    let policy = |style| HostCallPolicy {
        passing: vec![style],
        effects: Default::default(),
    };
    let author = |passing| {
        let mut builder = ModuleBuilder::new("game", &Default::default()).unwrap();
        let player = player(&mut builder, HostReflectionPolicy::Hidden, false)
            .apply([])
            .unwrap();
        let mut declaration = FunctionDecl::new("bounce")
            .parameter("p", player.clone())
            .returns(player);
        if let Some(style) = passing {
            declaration = declaration.host_policy(policy(style));
        }
        let function = builder.define_function(declaration).unwrap();
        (builder, function)
    };
    let raw = || {
        NativeBinding::new([Codec::Value], Codec::Value, |_| {
            panic!("raw entry must not run")
        })
    };
    let (mut incomplete, function) = author(None);
    let error = incomplete.bind(function, raw()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("requires a Host policy on the binding")
    );

    let (mut builder, function) = author(Some(HostPassingStyle::Owned));
    let binding = |style| {
        host::callback(policy(style), |_, _| {
            panic!("admission must not invoke Rust")
        })
    };
    let error = builder
        .bind(function.clone(), binding(HostPassingStyle::SharedBorrow))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("binding differs from declared native access policy")
    );
    builder
        .bind(function, binding(HostPassingStyle::Owned))
        .unwrap();
    let provider = builder.finish().unwrap();
    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();

    // Build all executable records from the same independent requirement, so an
    // internal disagreement between public ABI and template can't mask a missing policy.
    let executable = |passing: Option<HostPassingStyle>| {
        let mut required = provider.to_declaration();
        required.functions[0].host_policy = passing.map(policy);
        free_function_program(&required)
    };
    let missing = executable(None);
    assert_eq!(
        verify_program(&missing, &Default::default()),
        Err(BytecodeVerificationError::InvalidPublicAbi)
    );
    let required = VerifiedProgram::new(
        executable(Some(HostPassingStyle::SharedBorrow)),
        &Default::default(),
    )
    .unwrap();
    let error = runtime
        .load_verified_program("mismatch", required)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error
            .to_string()
            .contains("differs from its installed contract"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    load_bytecode(
        &mut runtime,
        "matching",
        executable(Some(HostPassingStyle::Owned)),
    )
    .unwrap();
}

#[test]
fn installed_host_functions_are_available() {
    let calls = Arc::new(Mutex::new(0usize));
    let calls_for_host = calls.clone();
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    let function_policy = HostCallPolicy {
        passing: vec![],
        effects: Default::default(),
    };
    let function = module
        .define_function(FunctionDecl::new("tick").host_policy(function_policy.clone()))
        .unwrap();
    module
        .bind(
            function,
            host::callback(
                function_policy,
                move |_: &mut HostCallContext<'_>, _: &[ValueView<'_>]| {
                    *calls_for_host.lock().unwrap() += 1;
                    Ok(ValueView::unit())
                },
            ),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let program = free_function_program(&module.to_declaration());
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    let loaded_program = load_bytecode(&mut runtime, "tick", program).unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    let result = invoke(&mut runtime, &loaded, 0, &[]).unwrap();
    runtime
        .memory
        .scope(&runtime.resources, |cx, _| {
            assert!(result.get(cx)?.is_unit());
            Ok(())
        })
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn rejects_duplicate_host_function_symbols() {
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    let declaration_policy = HostCallPolicy {
        passing: vec![],
        effects: Default::default(),
    };
    let declaration = FunctionDecl::new("tick").host_policy(declaration_policy.clone());
    let function = module.define_function(declaration.clone()).unwrap();
    assert!(module.define_function(declaration).is_err());
    module
        .bind(
            function,
            host::callback(
                declaration_policy,
                |_: &mut HostCallContext<'_>, _: &[ValueView<'_>]| Ok(ValueView::unit()),
            ),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    assert_eq!(
        module.install(&mut runtime).unwrap_err().kind(),
        RuntimeErrorKind::MetadataConflict
    );
    let loaded_program = load_bytecode(
        &mut runtime,
        "original",
        free_function_program(&module.to_declaration()),
    )
    .unwrap();
    let loaded = runtime.select_program(&loaded_program).unwrap();
    let result = invoke(&mut runtime, &loaded, 0, &[]).unwrap();
    runtime
        .memory
        .scope(&runtime.resources, |cx, _| {
            assert!(result.get(cx)?.is_unit());
            Ok(())
        })
        .unwrap();
}

#[test]
fn registers_host_type_metadata_with_stable_runtime_type_identity() {
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    let player = player(&mut module, HostReflectionPolicy::Metadata, true);

    let module_id = player.id().parent().unwrap().clone();
    assert_eq!(
        module_id.child(DefinitionKind::HostType, "Player", 0).ok(),
        Some(player.id())
    );
    assert!(
        !module.declarations().types.contains_key(
            &module_id
                .child(DefinitionKind::NativeType, "Player", 0)
                .unwrap()
        )
    );
    module
        .implement(player.clone(), |group| {
            group.inherent_impl(|methods| {
                let heal_policy = HostCallPolicy {
                    passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
                    effects: Default::default(),
                };
                let heal = methods.define_method(
                    MethodDecl::instance("heal")
                        .parameter("hp", Type::i32())
                        .returns(Type::i32())
                        .host_policy(heal_policy.clone()),
                )?;
                methods.bind(
                    heal,
                    host::callback(
                        heal_policy,
                        |_: &mut HostCallContext<'_>, args: &[ValueView<'_>]| {
                            args[1]
                                .as_i32()
                                .map(ValueView::from)
                                .ok_or_else(|| HostError::new("expected i32"))
                        },
                    ),
                )
            })
        })
        .unwrap();
    let module = module.finish().unwrap();
    let fingerprint = AbiFingerprint(
        fingerprint::schema(
            &player.id(),
            &module.declaration().types[0],
            &Default::default(),
        )
        .unwrap(),
    );
    let mut first = Runtime::default();
    let mut second = Runtime::default();
    module.install(&mut first).unwrap();
    module.install(&mut second).unwrap();
    let type_info = first.types().get_by_name("game::Player").unwrap();
    let type_id = type_info.id;
    assert_eq!(first.types().get(type_id).unwrap().id, type_id);
    assert_eq!(type_info.kind, TypeKind::HostObject);
    assert_eq!(type_info.abi_fingerprint, fingerprint);
    assert_eq!(type_info.fields[0].name, "hp");

    assert!(type_info.fields[0].readable && type_info.fields[0].writable);
    let i32_id = first.types().get_by_name("i32").unwrap().id;
    assert_eq!(type_info.fields[0].ty, i32_id);
    assert_eq!(type_info.methods[0].name, "heal");
    assert_eq!(type_info.methods[0].params[0].name, "self");
    assert_eq!(type_info.methods[0].params[0].ty, type_id);
    assert_eq!(type_info.methods[0].params[1].ty, i32_id);
    assert_eq!(type_info.methods[0].return_type, i32_id);
    let other = second.types().get_by_name("game::Player").unwrap();
    assert_eq!(other.abi_fingerprint, type_info.abi_fingerprint);
    assert_eq!(
        other.fields[0].abi_fingerprint,
        type_info.fields[0].abi_fingerprint
    );
    assert_eq!(
        other.methods[0].abi_fingerprint,
        type_info.methods[0].abi_fingerprint
    );
    let root = root(&mut first);
    first
        .memory
        .scope(&first.resources, |cx, _| {
            let value = root.get(cx)?.object().unwrap();
            let object = cx.downcast::<HostRootObject>(value)?;
            assert_eq!(cx.read(object, HostRootObject::handle).type_id(), type_id);
            Ok(())
        })
        .unwrap();
}

#[test]
fn builder_fields_execute_reads_and_writes_through_source_free_loading() {
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    let player = player(&mut module, HostReflectionPolicy::Hidden, true);
    let field = module.define_host_field(player, "hp").unwrap();
    let hp = Arc::new(AtomicI32::new(17));
    let read_hp = hp.clone();
    let write_hp = hp.clone();
    module
        .bind_host_field(
            &field,
            HostFieldBinding::new(move |_, _| Ok(ValueView::from(read_hp.load(Ordering::Relaxed))))
                .with_setter(move |_, _, value| {
                    let value = value.as_i32().unwrap();
                    let hp = write_hp.clone();
                    Ok(PreparedHostFieldWrite::new(move || {
                        hp.store(value, Ordering::Relaxed)
                    }))
                }),
        )
        .unwrap();
    let provider = module.finish().unwrap();
    let bytecode = support::authored::compile(
        "builder-host-field.kgr",
        include_str!("../../../tests/fixtures/native/builder-host-field.kgr"),
        &[(
            &provider,
            include_str!("../../../tests/fixtures/providers/builder-host-field.kgr"),
        )],
    );
    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    let program = load_bytecode(
        &mut runtime,
        "builder-host-field",
        bytecode.into_unverified(),
    )
    .unwrap();
    let receiver = root(&mut runtime);
    let readonly = runtime
        .memory
        .scope(&runtime.resources, |cx, _| {
            let receiver = receiver.get(cx)?;
            let narrowed = runtime
                .host
                .narrow_argument_scoped(cx, receiver, &runtime.resources)?
                .unwrap()
                .unwrap();
            narrowed.retain(cx)
        })
        .unwrap();
    let exchange = |runtime: &mut Runtime, receiver: &RootedValue| {
        runtime.with_host_scope(|scope| {
            let receiver = scope.import(receiver)?;
            Runtime::execute_scoped(
                scope,
                &program,
                "exchange",
                &[receiver, ValueView::from(42_i32)],
                &Default::default(),
            )
            .map(|result| result.as_i32())
        })
    };
    let error = exchange(&mut runtime, &readonly).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("readonly"));
    assert_eq!(hp.load(Ordering::Relaxed), 17);
    assert_eq!(exchange(&mut runtime, &receiver).unwrap(), Some(17));
    assert_eq!(hp.load(Ordering::Relaxed), 42);
}

#[test]
fn rejects_duplicate_host_type_names() {
    let mut module = ModuleBuilder::new("game", &Default::default()).unwrap();
    player(&mut module, HostReflectionPolicy::Hidden, false);
    let mut duplicate = module.define_type("Player").unwrap();
    duplicate
        .external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        })
        .unwrap();
    assert!(duplicate.finish().is_err());
    let module = module.finish().unwrap();
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    let before = runtime.types().get_by_name("game::Player").unwrap();
    assert_eq!(
        module.install(&mut runtime).unwrap_err().kind(),
        RuntimeErrorKind::MetadataConflict
    );
    assert_eq!(
        runtime.types().get_by_name("game::Player").unwrap().id,
        before.id
    );
    drop(root(&mut runtime));
}
