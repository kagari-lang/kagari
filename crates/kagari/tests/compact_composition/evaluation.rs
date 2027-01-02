//! Preserve evaluation order, typed provider boundaries and committed mutations.
use super::{build, covered, engines, input, load, packages::registered, stripped_route};
use kagari::engine::source::SourceSession;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_runtime::{
    compact::{
        CompactProviders, Converted, Engine, HostPackage, LinkError, ManagedOutput, NativeCtx,
        NativeFault, NativeFn, NativeLinkFault, RuntimeLimits, typed,
    },
    error::RuntimeErrorKind,
};
use kagari_stdlib::{io, portable};
use kagari_types::{declaration::FnSignatureCore, scalar::BuiltinType, ty::Ty};
use rstest::rstest;
use std::{
    slice,
    sync::{Arc, Mutex},
};

fn provider(package: &str, name: &str, result: Ty) -> ExecutableModule {
    let identity = ModuleIdentity::root(package);
    let binding = binding_id(&identity, name).unwrap();
    ExecutableModule {
        identity,
        native_declarations: vec![NativeDeclaration {
            declaration: binding.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: name.into(),
                    params: vec![],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: result,
                },
                implementation: CallableImplementation::Native(binding),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn array_type() -> Ty {
    Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))
}

struct Memory<const INITIAL: i32>;

impl<const INITIAL: i32> NativeFn for Memory<INITIAL> {
    type Args = ();
    type Output = ManagedOutput<Converted<Vec<i32>>>;

    fn call(context: &mut NativeCtx<'_, '_>, (): ()) -> Result<Self::Output, NativeFault> {
        context.encode_value(vec![INITIAL, 0, 0])
    }
}

fn install<const INITIAL: i32>(
    providers: CompactProviders,
    module: &ExecutableModule,
    cancel: &CancellationToken,
) -> Engine {
    HostPackage::install_with_providers(providers, slice::from_ref(module), cancel, |package| {
        package.bind_native(
            &module.native_declarations[0].declaration,
            typed::<Memory<INITIAL>>(),
        )
    })
    .unwrap()
    .0
}

#[test]
fn native_array_and_tuple_require_distinct_installations() {
    let cancel = CancellationToken::default();
    let caller = "language/collection_access/host_array_caller.kgr";
    let array = "language/collection_access/host_array_provider.kgr";
    let tuple = "language/collection_access/host_tuple_provider.kgr";
    let contract = provider("demo", "values", array_type());
    let changed = provider(
        "demo",
        "values",
        Ty::tuple(vec![Ty::builtin(BuiltinType::I32)]),
    );
    let compile = |path, declaration: &ExecutableModule| {
        registered(
            path,
            caller,
            "demo",
            declaration.identity.clone(),
            vec![declaration.clone()],
            &cancel,
        )
        .to_bytes(&cancel)
        .unwrap()
    };
    let bytes = compile(array, &contract);
    let incompatible = compile(tuple, &changed);
    let engine = install::<40>(
        portable::installation(Default::default(), &cancel).unwrap(),
        &contract,
        &cancel,
    );
    let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    assert!(
        matches!(engine.link(load(&incompatible,&cancel),&cancel), Err(LinkError::NativeImport{declaration,source:NativeLinkFault::Mismatch}) if declaration==contract.native_declarations[0].declaration)
    );
    for path in [array, tuple, caller] {
        covered("host", path);
    }
}

#[test]
fn failed_compound_shift_keeps_the_original_value_and_both_effects() {
    let cancel = CancellationToken::default();
    let module = provider("demo", "memory", array_type());
    let source = "language/numeric_operations/shift_memory.kgr";
    let caller = "language/numeric_operations/shift_commit.kgr";
    let image = registered(
        source,
        caller,
        "demo",
        module.identity.clone(),
        vec![module.clone()],
        &cancel,
    );
    let bytes = image.to_bytes(&cancel).unwrap();
    for (engine, jit) in engines(|| {
        install::<7>(
            portable::installation(Default::default(), &cancel).unwrap(),
            &module,
            &cancel,
        )
    }) {
        let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        let Err(fault) = actor.run_entry_with_cancel(&cancel) else {
            panic!("expected bad shift")
        };
        assert_eq!(fault.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(fault.to_string(), "integer shift out of range");
        assert_eq!(
            fault.location().unwrap().function().declaration.name(),
            Some("main")
        );
        for path in [source, caller] {
            stripped_route(path, jit, actor.jit_entries() > 0);
        }
        let snapshot = program.bind::<(), Vec<i32>>("snapshot").unwrap();
        assert_eq!(actor.call(snapshot, ()).unwrap(), [7, 1, 2]);
    }
    covered("shift", source);
    covered("shift", caller);
}

enum Outcome {
    Returned(i32),
    Shared,
    Removed,
    Bounds,
    Cancel,
}

const OBSERVE: &str = "language/language_contract/observe-vector.kgr";

#[test]
fn evaluation_order_declaration_initializer_trap() {
    check_evaluation_order(
        "declaration-initializer-trap-preserves-earlier-write",
        &["committed"],
        Outcome::Bounds,
    );
    // This caller owns coverage for the provider shared by the abrupt-exit cases.
    covered("evaluation", OBSERVE);
}

#[rstest]
#[case::collection_constructor("collection-constructor-traps", &["begin"], Outcome::Bounds)]
#[case::collection_insertion("collection-insertion-traps", &["begin", "key", "value", "put", "key", "value", "put"], Outcome::Bounds)]
#[case::collection_exit("collection-early-exit", &["begin", "item", "append", "item"], Outcome::Returned(42))]
#[case::collection_repeat("collection-repeat", &["value", "count", "value", "count"], Outcome::Returned(42))]
#[case::compound("assignment-evaluates-target-first", &["root","index","rhs"],Outcome::Returned(22))]
#[case::plain("plain-assignment-evaluates-target-first", &["root","index","rhs"],Outcome::Returned(42))]
#[case::nested("nested-location-evaluated-once", &["index","rhs"],Outcome::Returned(22))]
#[case::removed("rhs-removes-compound-target", &["removed"], Outcome::Removed)]
#[case::typed("typed-access-with-declared-native-call", &["before return"], Outcome::Returned(5))]
#[case::discarded("declaration-initializer-runs-once-including-ignored-fields", &["discarded","initializer","right","left","left","right"],Outcome::Returned(2))]
#[case::cancel("declaration-initializer-cancellation-preserves-earlier-write", &["committed","pending"], Outcome::Cancel)]
#[case::derive_cancel("derive-live-members-and-cancellation", &["committed","pending"], Outcome::Cancel)]
#[case::default_cancel("struct-update-default-cancellation-preserves-base-write", &["explicit","base","default-cancel"],Outcome::Cancel)]
#[case::overridden("struct-update-fields-precede-once-only-default-even-when-all-overridden",&["default","right","left","default"],Outcome::Returned(42))]
#[case::pressure("struct-update-pending-explicit-heap-value-survives-collecting-default", &["explicit","default-enter","default-exit"],Outcome::Returned(2088))]
#[case::shared("struct-update-reads-omitted-fields-after-alias-effects-and-shares-inner-values",&["explicit","base"], Outcome::Shared)]
fn evaluation_order(#[case] name: &str, #[case] expected: &[&str], #[case] outcome: Outcome) {
    check_evaluation_order(name, expected, outcome);
}

fn check_evaluation_order(name: &str, expected: &[&str], outcome: Outcome) {
    let path = format!("language/language_contract/evaluation/{name}.kgr");
    let cancel = CancellationToken::default();
    let memory = matches!(outcome, Outcome::Bounds | Outcome::Cancel)
        .then(|| provider("observe", "vector", array_type()));
    let image = if let Some(module) = &memory {
        registered(
            OBSERVE,
            &path,
            "observe",
            module.identity.clone(),
            vec![module.clone()],
            &cancel,
        )
    } else {
        let session = SourceSession::standard(None, &cancel).unwrap();
        build(&session, &format!("memory://{path}"), &input(&path))
    };
    let bytes = image.to_bytes(&cancel).unwrap();
    let messages = Arc::new(Mutex::new(Vec::new()));
    let active = Arc::new(Mutex::new(CancellationToken::default()));
    for (engine, jit) in engines(|| {
        let sink = Arc::clone(&messages);
        let signal = Arc::clone(&active);
        let output = io::bindings(move |text, suffix| {
            assert!(suffix.is_empty());
            sink.lock().unwrap().push(text.to_owned());
            if matches!(text, "pending" | "default-cancel") {
                signal.lock().unwrap().cancel();
            }
            Ok(())
        });
        let providers = portable::installation(
            portable::InstallationOptions {
                output: Some(output),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        match &memory {
            Some(module) => install::<0>(providers, module, &cancel),
            None => providers.into_engine(),
        }
    }) {
        let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        if matches!(outcome, Outcome::Cancel) && !EXECUTION_CANCELLATION {
            continue;
        }
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 8192,
            ..Default::default()
        });
        messages.lock().unwrap().clear();
        let running = CancellationToken::default();
        *active.lock().unwrap() = running.clone();
        actor.start_backend_observation();
        let result = actor.run_entry_with_cancel(&running);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(counts.interpreted > 0, !jit, "{path} {counts:?}");
        assert_eq!(counts.jit > 0, jit, "{path} {counts:?}");
        match outcome {
            Outcome::Returned(value) => assert_eq!(result.unwrap().scalar::<i32>(), Some(value)),
            Outcome::Shared => assert_eq!(result.unwrap().scalar::<bool>(), Some(true)),
            Outcome::Removed => {
                let error = result.err().expect("removed target");
                assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
                assert_eq!(
                    error.to_string(),
                    "native call failed: collection index out of bounds"
                );
            }
            Outcome::Bounds | Outcome::Cancel => {
                let error = result.err().expect("abrupt initializer");
                let kind = if matches!(outcome, Outcome::Cancel) {
                    RuntimeErrorKind::Cancelled
                } else {
                    RuntimeErrorKind::IndexOutOfBounds
                };
                assert_eq!(error.kind(), kind);
                let read = program.bind::<(), i32>("committed").unwrap();
                assert_eq!(actor.call(read, ()).unwrap(), 42);
            }
        }
        assert_eq!(messages.lock().unwrap().as_slice(), expected);
    }
    if !matches!(outcome, Outcome::Cancel) || EXECUTION_CANCELLATION {
        covered("evaluation", &path);
    }
}
