use super::providers::{bind_host, check, declaration, host_type, provider_engine};
use crate::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
    program::Program,
    runtime::Runtime,
};
use kagari_contract::declarations::{
    host::{
        HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy, PathAccess,
    },
    module::ModuleDecl as NativeModuleDecl,
    reference::ReferenceAccess,
};
use kagari_runtime::{
    error::{RuntimeError, RuntimeErrorKind},
    frame::ExecutionFrame,
    host::{HostObjectId, HostSchemaEpoch},
    native::{
        assembly::authoring::PendingBinding,
        catalog::DeclarationCatalog,
        host,
        installation::source::HostRegistrations,
        storage::NativeStorage,
        typed::{NativeContext, loans::LoanContext},
        types::TypeRef,
    },
    reload::ReloadValidationError,
    session::{ExecutionEvent, ExecutionObserver},
    value::view::ValueView,
};
use kagari_types::declaration::FnSignatureCore;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

fn decoded_program(engine: &KagariEngine, filename: &str, source: &str) -> Program {
    let checked = check(engine, "game", filename, source).unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let bytes = artifact.to_bytes().unwrap();
    Program::from_artifact(
        BytecodeArtifact::from_bytes(&bytes).unwrap(),
        &Default::default(),
        &Default::default(),
    )
    .unwrap()
}

kagari_runtime::native_data! { struct Stats { hp: i32 } }

#[test]
fn opaque_loans_accept_compatible_reloaded_descriptors() {
    let decl = declaration(
        "game",
        &["reload"],
        include_str!("../../../../tests/fixtures/embedding/reload/opaque-loans-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&decl);
    bindings
        .bind_storage("Stats", NativeStorage::data::<Stats>())
        .unwrap();
    let receiver = |access| {
        move |_: &FnSignatureCore, _: &DeclarationCatalog| {
            Ok(NativeCallableContract {
                receiver_access: Some(access),
                ..Default::default()
            })
        }
    };
    bindings
        .bind_contract(
            NativeTarget::ImplMethod {
                header: "impl Stats",
                method: "read",
            },
            receiver(ReferenceAccess::Shared),
            PendingBinding::implementation(|_: &mut LoanContext<'_>, (stats,): (&Stats,)| {
                Ok(stats.hp)
            }),
        )
        .unwrap();
    bindings
        .bind_contract(
            NativeTarget::ImplMethod {
                header: "impl Stats",
                method: "heal",
            },
            receiver(ReferenceAccess::Mutable),
            PendingBinding::implementation(|_: &mut LoanContext<'_>, (stats,): (&mut Stats,)| {
                stats.hp += 1;
                Ok(stats.hp)
            }),
        )
        .unwrap();
    let engine = provider_engine(
        Default::default(),
        vec![bindings],
        Default::default(),
        false,
    );
    let initial = decoded_program(
        &engine,
        "scoped-reload.kgr",
        include_str!("../../../../tests/fixtures/embedding/reload/opaque-loans-v1.kgr"),
    );
    let replacement = decoded_program(
        &engine,
        "scoped-reload.kgr",
        include_str!("../../../../tests/fixtures/embedding/reload/opaque-loans-v2.kgr"),
    );
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&initial, Default::default()).unwrap();
    let current = loaded.clone();
    let before = runtime.select_program(&loaded).unwrap();
    let provider = engine
        .native_installation()
        .executable_modules()
        .iter()
        .find(|module| &module.identity == decl.identity())
        .unwrap();
    let stats = provider
        .native_storage
        .iter()
        .find(|entry| entry.definition.name == "Stats")
        .unwrap();
    let mut stats_owner = NativeModuleDecl::new(provider.identity.clone());
    stats_owner.types.push(stats.definition.clone());
    let stats = TypeRef::from_module(&stats_owner, "Stats").unwrap();
    let descriptor = runtime
        .bind_native_type::<Stats>(&loaded.root(), &stats, &[])
        .unwrap();
    let value = descriptor
        .create(
            &mut NativeContext::new(&mut runtime, &before).unwrap(),
            Stats { hp: 40 },
        )
        .unwrap();
    let alias = value.clone();
    assert_eq!(
        runtime
            .execute_typed::<_, i32>(&loaded, "inspect", (alias.clone(),), &context)
            .unwrap(),
        40
    );

    runtime
        .program(&loaded)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&replacement, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&loaded, &candidate, Default::default()))
        .unwrap();
    let after = runtime.select_program(&current).unwrap();
    assert_ne!(before.epoch, after.epoch);
    for (entry, expected) in [
        ("inspect", 140),
        ("heal", 41),
        ("inspect", 141),
        ("heal", 42),
    ] {
        let (program, argument) = if entry == "inspect" {
            (&loaded, &alias)
        } else {
            (&current, &value)
        };
        assert_eq!(
            runtime
                .execute_typed::<_, i32>(program, entry, (argument.clone(),), &context)
                .unwrap(),
            expected
        );
    }
    {
        let mut cx = NativeContext::new(&mut runtime, &after).unwrap();
        assert_eq!(value.read(&mut cx, |stats| Ok(stats.hp)).unwrap(), 42);
        alias
            .edit(&mut cx, |stats| {
                stats.hp += 1;
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(
        runtime
            .execute_typed::<_, i32>(&loaded, "inspect", (value,), &context)
            .unwrap(),
        143
    );
}

#[derive(Debug)]
struct ContextObserver(Arc<AtomicUsize>);

impl ExecutionObserver for ContextObserver {
    fn observe(
        &mut self,
        runtime: &Runtime,
        _: ExecutionEvent,
        _: &[ExecutionFrame],
    ) -> Result<(), RuntimeError> {
        assert_eq!(runtime.execution_time_millis()?, 123);
        assert!(runtime.execution_options().record_host_calls);
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn scoped_host_entries_use_explicit_context_and_release_argument_loans() {
    const HP: HostObjectId = HostObjectId(1);
    const GOLD: HostObjectId = HostObjectId(2);

    let decl = declaration(
        "game",
        &["scoped"],
        include_str!("../../../../tests/fixtures/embedding/host/scoped-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&decl);
    let schema = host_type(
        &decl,
        "Counter",
        HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
            path_access: PathAccess::ReadWrite,
        },
    );
    let state = Arc::new(Mutex::new((40, 25)));
    let heal_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::UniqueBorrow; 2],
        effects: HostFunctionEffects {
            may_mutate_host_state: true,
            ..Default::default()
        },
    };
    let write = state.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "heal" },
        heal_policy.clone(),
        host::callback(heal_policy, move |cx, _| {
            for id in [HP, GOLD] {
                let root = cx.runtime().host().root(id).unwrap();
                assert_eq!(
                    cx.borrows()
                        .borrow_shared(id, root.type_id())
                        .unwrap_err()
                        .kind(),
                    RuntimeErrorKind::HostBorrowConflict
                );
            }
            let mut state = write.lock().unwrap();
            state.0 += 30;
            state.1 -= 5;
            Ok(ValueView::from(state.0))
        }),
    );
    let read_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow],
        effects: Default::default(),
    };
    let inspect = state.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "read" },
        read_policy.clone(),
        host::callback(read_policy, move |cx, _| {
            let root = cx.runtime().host().root(HP).unwrap();
            assert_eq!(
                cx.borrows()
                    .borrow_unique(HP, root.type_id())
                    .unwrap_err()
                    .kind(),
                RuntimeErrorKind::HostBorrowConflict
            );
            Ok(ValueView::from(inspect.lock().unwrap().0))
        }),
    );
    let engine = provider_engine(
        Default::default(),
        vec![bindings],
        HostRegistrations {
            types: vec![schema],
            ..Default::default()
        },
        false,
    );
    let program = decoded_program(
        &engine,
        "scoped-sdk.kgr",
        include_str!("../../../../tests/fixtures/embedding/host/scoped-context.kgr"),
    );
    let mut runtime = engine.runtime(ExecutionContext::default());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let counter = runtime
        .types()
        .get_by_name("game::scoped::Counter")
        .unwrap()
        .id;
    let [hp, gold] = [HP, GOLD].map(|id| {
        let root = runtime
            .register_host_root(id, counter, HostSchemaEpoch::new(0))
            .unwrap();
        runtime.host_root_value(root).unwrap()
    });
    runtime.collect_garbage().unwrap();
    let baseline_roots = runtime.gc_stats().root_registrations;
    let observations = Arc::new(AtomicUsize::new(0));
    runtime
        .set_execution_observer(ContextObserver(observations.clone()))
        .unwrap();
    let mut context = ExecutionContext {
        tracing_enabled: true,
        ..Default::default()
    };
    context.inputs.unix_time_millis = 123;
    runtime
        .with_host_scope(|scope| {
            let hp = scope.import(&hp)?;
            let gold = scope.import(&gold)?;
            let args = [hp, gold];
            let unsupported = ExecutionContext {
                jit_policy: JitPolicy::Enabled,
                ..context.clone()
            };
            assert_eq!(
                Runtime::execute_scoped(scope, &loaded, "tick", &args, &unsupported)
                    .unwrap_err()
                    .kind(),
                RuntimeErrorKind::UnsupportedExecution
            );
            let cancelled = ExecutionContext {
                cancellation: Default::default(),
                ..context.clone()
            };
            cancelled.cancellation.cancel();
            assert_eq!(
                Runtime::execute_scoped(scope, &loaded, "tick", &args, &cancelled)
                    .unwrap_err()
                    .kind(),
                RuntimeErrorKind::Cancelled
            );
            assert_eq!(*state.lock().unwrap(), (40, 25));

            // The first unique reservation must be released when the second argument aliases it.
            assert_eq!(
                Runtime::execute_scoped(scope, &loaded, "tick", &[hp, hp], &context)
                    .unwrap_err()
                    .kind(),
                RuntimeErrorKind::HostBorrowConflict
            );
            assert_eq!(
                Runtime::execute_scoped(scope, &loaded, "inspect", &[hp], &context)?.as_i32(),
                Some(40)
            );
            assert_eq!(
                Runtime::execute_scoped(scope, &loaded, "tick", &args, &context)?.as_i32(),
                Some(70)
            );
            assert_eq!(
                Runtime::execute_scoped(scope, &loaded, "inspect", &[hp], &context)?.as_i32(),
                Some(70)
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(*state.lock().unwrap(), (70, 20));
    assert!(observations.load(Ordering::Relaxed) > 0);
    assert!(runtime.execution_root().is_none());
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, baseline_roots);
    assert!(!runtime.is_quarantined());
}
