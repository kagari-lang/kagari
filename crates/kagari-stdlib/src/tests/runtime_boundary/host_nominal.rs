//! Nominal Host identities and callable boundaries share one declaration owner.
use crate::tests::{runtime_boundary::support::compile_program, support::bytecode::load_bytecode};
use crate::{authored_standard, test_library};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::tests::support::native::{invoke::invoke, program::free_function_program};

use kagari_bytecode::{
    artifact::KbcArtifact,
    program::{BytecodeProgram, ModuleRef},
};
use kagari_exec::declarations::{
    FieldDef,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
        HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
    },
};
use kagari_runtime::{
    Runtime,
    error::RuntimeErrorKind,
    host::{HostError, HostObjectId, HostSchemaEpoch},
    metadata::TypeId,
    module::InstalledProgram,
    native::{
        builder::ModuleBuilder, catalog::DeclarationCatalog,
        conversion::context::ConversionContext, declarations::FunctionDecl, host::callback,
        module::NativeModule, types::Type,
    },
    value::{carriers::RootedValue, view::ValueView},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const PLAYER_PROVIDER: &str =
    include_str!("../../../tests/fixtures/runtime_boundary/host-player-provider.kgr");

fn object_module(identity: &str, fields: Vec<FieldDef>) -> (NativeModule, Type) {
    let mut module = ModuleBuilder::new(identity, &Default::default()).unwrap();
    let mut player = module.define_type("Player").unwrap();
    player
        .external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
        })
        .unwrap();
    for field in fields {
        player.field(field).unwrap();
    }
    let player = player.finish().unwrap().apply([]).unwrap();
    (module.finish().unwrap(), player)
}

fn root(runtime: &mut Runtime, name: &str, object: u64) -> (TypeId, RootedValue) {
    let ty = runtime.types().get_by_name(name).unwrap().id;
    let root = runtime
        .register_host_root(HostObjectId(object), ty, HostSchemaEpoch::new(0))
        .unwrap();
    (ty, runtime.host_root_value(root).unwrap())
}

// External-ID values use synchronous Host scope admission; the owned scheduler
// deliberately rejects them because a parked invocation cannot retain Host state.
fn wrap_root(runtime: &mut Runtime, factory: &InstalledProgram, root: &RootedValue) -> RootedValue {
    runtime
        .with_host_scope(|scope| {
            let root = scope.import(root)?;
            let tuple =
                Runtime::execute_scoped(scope, factory, "wrap", &[root], &Default::default())?;
            scope.retain(&tuple)
        })
        .unwrap()
}

fn function(name: &str, parameter: Type, passing: HostPassingStyle) -> FunctionDecl {
    FunctionDecl::new(name)
        .parameter("value", parameter)
        .host_policy(HostCallPolicy {
            passing: vec![passing],
            effects: Default::default(),
        })
}

fn program(module: &NativeModule, providers: &[&NativeModule]) -> BytecodeProgram {
    let mut records = None;
    for module in std::iter::once(module).chain(providers.iter().copied()) {
        let current = free_function_program(module.declaration());
        if let Some(program) = &mut records {
            let program: &mut BytecodeProgram = program;
            program.modules.extend(current.modules);
        } else {
            records = Some(current);
        }
    }
    let mut records = records.unwrap();
    let external_types: Vec<_> = records
        .modules
        .iter()
        .flat_map(|module| module.external_types.iter().cloned())
        .collect();
    records.modules[0].external_types = external_types;
    records.modules[0].dependencies = (1..records.modules.len()).map(ModuleRef::new).collect();
    records
}

#[test]
fn declaration_conflicts_and_invalid_identities_do_not_partially_register_metadata() {
    let (original, _) = object_module("game", vec![]);
    let mut runtime = Runtime::default();
    original.install(&mut runtime).unwrap();
    let before = runtime.types().len();
    let player = runtime.types().get_by_name("game::Player").unwrap();
    let (conflict, _) = object_module(
        "game",
        vec![FieldDef {
            name: "hp".into(),
            ty: Ty::builtin(BuiltinType::I32),
            visibility: Visibility::Public,
            mutable: false,
            host_policy: Some(HostFieldPolicy { readable: true }),
        }],
    );
    assert_eq!(
        conflict.install(&mut runtime).unwrap_err().kind(),
        RuntimeErrorKind::MetadataConflict
    );
    assert_eq!(runtime.types().len(), before);
    assert_eq!(runtime.types().get_by_name("game::Player").unwrap(), player);
    let mut invalid = original.to_declaration();
    invalid.types[0].name.clear();
    assert!(
        ModuleBuilder::from_declaration(invalid, &Default::default(), BTreeMap::new())
            .unwrap()
            .finish()
            .is_err()
    );
    assert_eq!(runtime.types().len(), before);
    let (next, _) = object_module("other", vec![]);
    next.install(&mut runtime).unwrap();
    assert_eq!(
        runtime
            .types()
            .get_by_name("other::Player")
            .unwrap()
            .id
            .index(),
        before
    );
    drop(root(&mut runtime, "game::Player", 1));
    drop(root(&mut runtime, "other::Player", 2));
}

#[test]
fn nested_signature_types_must_be_bound_before_program_publication() {
    let (owner, player) = object_module("game", vec![]);
    let mut module = ModuleBuilder::new("host", test_library::catalog())
        .unwrap()
        .with_modules(&[&owner])
        .unwrap();
    let parameter =
        Type::tuple([test_library::enum_ref("Option").apply([player]).unwrap()]).unwrap();
    let take = module
        .define_function(function("take", parameter, HostPassingStyle::Owned))
        .unwrap();
    module
        .bind(
            take,
            callback(
                HostCallPolicy {
                    passing: vec![HostPassingStyle::Owned],
                    effects: Default::default(),
                },
                |_, _| panic!("linking cannot invoke callbacks"),
            ),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let bytecode = authored_standard::compile_with(
        "nested.kgr",
        include_str!("../../../tests/fixtures/runtime_boundary/host-nested-signature-client.kgr"),
        false,
        &[
            (&owner, PLAYER_PROVIDER),
            (
                &module,
                include_str!(
                    "../../../tests/fixtures/runtime_boundary/host-nested-signature-provider.kgr"
                ),
            ),
        ],
        &Default::default(),
    )
    .into_unverified();
    let artifact =
        KbcArtifact::from_program(bytecode, Default::default(), &Default::default()).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    decoded
        .validate_for_loader(&Default::default(), &Default::default())
        .unwrap();
    let program = decoded.program;
    let mut runtime = authored_standard::STANDARD.runtime(Default::default());
    assert!(module.install(&mut runtime).is_err());
    assert!(load_bytecode(&mut runtime, "nominal", program.clone()).is_err());
    assert_eq!(runtime.modules().loaded_count(), 0);
    NativeModule::install_all(&[owner, module], &mut runtime).unwrap();
    load_bytecode(&mut runtime, "nominal", program).unwrap();
}

#[test]
fn roots_match_nominal_declarations_and_callback_results_keep_complete_types() {
    let (first, a) = object_module("first", vec![]);
    let (second, _) = object_module("second", vec![]);
    let calls = Arc::new(AtomicUsize::new(0));
    let wrong: Arc<Mutex<Option<RootedValue>>> = Arc::default();
    let providers = DeclarationCatalog::from_modules(&[&first, &second]).unwrap();
    let mut module = ModuleBuilder::new("host", &providers).unwrap();
    let take = module
        .define_function(function("take", a.clone(), HostPassingStyle::SharedBorrow))
        .unwrap();
    let observed = calls.clone();
    module
        .bind(
            take,
            callback(
                HostCallPolicy {
                    passing: vec![HostPassingStyle::SharedBorrow],
                    effects: Default::default(),
                },
                move |_, _| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    Ok(ValueView::unit())
                },
            ),
        )
        .unwrap();
    let result_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let result = module
        .define_function(
            FunctionDecl::new("wrong")
                .returns(Type::tuple([a]).unwrap())
                .host_policy(result_policy.clone()),
        )
        .unwrap();
    let captured = wrong.clone();
    let observed = calls.clone();
    module
        .bind(
            result,
            callback(result_policy, move |cx, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                cx.import(captured.lock().unwrap().as_ref().unwrap())
                    .map_err(|error| HostError::new(error.to_string()))
            }),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let program = program(&module, &[&first, &second]);
    let tuple_program = compile_program(
        &[(&second, PLAYER_PROVIDER)],
        "second-tuple.kgr",
        include_str!("../../../tests/fixtures/runtime_boundary/nominal-second-tuple.kgr"),
    );
    let mut runtime = Runtime::default();
    NativeModule::install_all(&[first, second, module], &mut runtime).unwrap();
    let installed = load_bytecode(&mut runtime, "nominal", program).unwrap();
    let loaded = runtime.select_program(&installed).unwrap();
    let tuple_installed = load_bytecode(&mut runtime, "second-tuple", tuple_program).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let (a_ty, a_value) = root(&mut runtime, "first::Player", 1);
    let (b_ty, b_value) = root(&mut runtime, "second::Player", 2);
    assert_ne!(a_ty, b_ty);
    *wrong.lock().unwrap() = Some(wrap_root(&mut runtime, &tuple_installed, &b_value));
    let returned = invoke(&mut runtime, &loaded, 0, std::slice::from_ref(&a_value)).unwrap();
    ConversionContext::new(&mut runtime, &loaded)
        .unwrap()
        .decode::<()>(&returned)
        .unwrap();
    let error = invoke(&mut runtime, &loaded, 0, std::slice::from_ref(&b_value)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        error
            .to_string()
            .contains("host arguments do not match the declared signature")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let error = invoke(&mut runtime, &loaded, 1, &[]).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        error
            .to_string()
            .contains("host result does not match the declared signature")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    wrong.lock().unwrap().take();
    drop((a_value, b_value));
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert!(!runtime.is_quarantined());
}

#[test]
fn identical_root_numbers_in_another_runtime_do_not_grant_access() {
    let (owner, player) = object_module("game", vec![]);
    let foreign_value: Arc<Mutex<Option<RootedValue>>> = Arc::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut module = ModuleBuilder::new(
        "host",
        &DeclarationCatalog::from_modules(&[&owner]).unwrap(),
    )
    .unwrap();
    let take = module
        .define_function(function(
            "take",
            Type::tuple([player.clone()]).unwrap(),
            HostPassingStyle::Owned,
        ))
        .unwrap();
    let observed = calls.clone();
    module
        .bind(
            take,
            callback(
                HostCallPolicy {
                    passing: vec![HostPassingStyle::Owned],
                    effects: Default::default(),
                },
                move |_, _| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    Ok(ValueView::unit())
                },
            ),
        )
        .unwrap();
    let result_policy = HostCallPolicy {
        passing: vec![],
        effects: Default::default(),
    };
    let result = module
        .define_function(
            FunctionDecl::new("foreign")
                .returns(player)
                .host_policy(result_policy.clone()),
        )
        .unwrap();
    let captured = foreign_value.clone();
    let observed = calls.clone();
    module
        .bind(
            result,
            callback(result_policy, move |cx, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                cx.import(captured.lock().unwrap().as_ref().unwrap())
                    .map_err(|error| HostError::new(error.to_string()))
            }),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let program = program(&module, &[&owner]);
    let tuple_program = compile_program(
        &[(&owner, PLAYER_PROVIDER)],
        "game-tuple.kgr",
        include_str!("../../../tests/fixtures/runtime_boundary/nominal-game-tuple.kgr"),
    );
    let mut local = Runtime::default();
    let mut foreign = Runtime::default();
    for runtime in [&mut local, &mut foreign] {
        NativeModule::install_all(&[owner.clone(), module.clone()], runtime).unwrap();
    }
    let type_id = local.types().get_by_name("game::Player").unwrap().id;
    let a = local
        .register_host_root(HostObjectId(1), type_id, HostSchemaEpoch::new(0))
        .unwrap();
    let b = foreign
        .register_host_root(HostObjectId(1), type_id, HostSchemaEpoch::new(0))
        .unwrap();
    assert_eq!(a.object_id(), b.object_id());
    assert_eq!(a.type_id(), b.type_id());
    assert_eq!(a.schema_epoch(), b.schema_epoch());
    assert_eq!(a.abi_fingerprint(), b.abi_fingerprint());
    assert_ne!(a, b);
    let error = local.host_root_value(b).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("host root is not registered"));
    let installed = load_bytecode(&mut local, "owner", program).unwrap();
    let loaded = local.select_program(&installed).unwrap();
    let tuple_installed = load_bytecode(&mut local, "tuple", tuple_program.clone()).unwrap();
    let foreign_installed = load_bytecode(&mut foreign, "tuple", tuple_program).unwrap();
    local.collect_garbage().unwrap();
    let baseline = local.gc_stats();
    let local_value = local.host_root_value(a).unwrap();
    let other = foreign.host_root_value(b).unwrap();
    *foreign_value.lock().unwrap() = Some(other.clone());
    let argument = wrap_root(&mut local, &tuple_installed, &local_value);
    assert!(invoke(&mut local, &loaded, 0, &[argument]).is_ok());
    let argument = wrap_root(&mut foreign, &foreign_installed, &other);
    assert_eq!(
        invoke(&mut local, &loaded, 0, &[argument])
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ModuleValidation
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        invoke(&mut local, &loaded, 1, &[]).unwrap_err().kind(),
        RuntimeErrorKind::HostCallFailure
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    foreign_value.lock().unwrap().take();
    drop((local_value, other));
    local.collect_garbage().unwrap();
    assert_eq!(local.gc_stats().objects, baseline.objects);
    assert_eq!(
        local.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert!(!local.is_quarantined());
}
