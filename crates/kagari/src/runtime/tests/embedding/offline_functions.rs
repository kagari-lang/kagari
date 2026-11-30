use super::providers::{bind_host, check, declaration, dependency, provider_engine};
#[cfg(feature = "native")]
use crate::program::native::NativeCompiler;
use crate::{
    context::{ExecutionContext, JitPolicy},
    engine::{
        KagariEngine,
        source::ArtifactOptions,
        source_bindings::{NativeBindings, NativeTarget},
    },
    program::Compilation,
    runtime::LoadOptions,
};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext, table::DefinitionId,
};
use kagari_contract::types::PublicItem;
use kagari_runtime::module::entry::ProgramEntry;
use kagari_runtime::{host::HostError, native::host, value::view::ValueView};
use kagari_source::source_database::SourceLayer;
use kagari_types::{
    callable::CallableImplementation,
    declaration::host::{HostCallPolicy, HostPassingStyle},
    scalar::BuiltinType,
    ty::Ty,
};
use std::sync::{Arc, Mutex};

fn echo_engine(returns_bool: bool, calls: Arc<Mutex<Vec<i32>>>) -> KagariEngine {
    let source = if returns_bool {
        include_str!("../../../../tests/fixtures/embedding/host/echo-incompatible-provider.kgr")
    } else {
        include_str!("../../../../tests/fixtures/embedding/host/echo-provider.kgr")
    };
    let decl = declaration("demo", &[], source);
    let mut bindings = NativeBindings::new(&decl);
    let echo_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::Owned],
        effects: Default::default(),
    };
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "echo" },
        echo_policy.clone(),
        host::callback(echo_policy, move |_, args| {
            let value = args[0]
                .as_i32()
                .ok_or_else(|| HostError::new("expected i32"))?;
            calls.lock().unwrap().push(value);
            Ok(if returns_bool {
                ValueView::from(true)
            } else {
                ValueView::from(value + 1)
            })
        }),
    );
    provider_engine(
        Default::default(),
        vec![bindings],
        Default::default(),
        false,
    )
}

fn echo_declaration(context: &DefinitionContext) -> DefinitionId {
    let owner = context
        .intern_root(&ModuleIdentity {
            package: PackageId("demo".into()),
            path: vec![],
        })
        .unwrap();
    context
        .intern_child(owner, DefinitionKind::Function, "echo", 0)
        .unwrap()
}

#[test]
fn offline_host_facades_preserve_linking_and_backend_call_traces() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let engine = echo_engine(false, calls.clone());
    let mut root = None;
    for (name, source) in [
        ("facade", "pub use demo::echo as call; pub use demo as api;"),
        (
            "relay",
            "pub use pkg::facade::call; pub use pkg::facade::api;",
        ),
        (
            "root",
            "use pkg::relay::call; use pkg::relay::api; use pkg::relay as facade; fn main() -> i32 { call(api::echo(facade::call(facade::api::echo(1)))) }",
        ),
    ] {
        let path = format!("mem://{name}");
        engine
            .bind_module(
                &path,
                ModuleIdentity {
                    package: PackageId("pkg".into()),
                    path: vec![name.into()],
                },
            )
            .unwrap();
        root = Some(
            engine
                .set_source(&path, source.into(), SourceLayer::Base)
                .unwrap(),
        );
    }

    let checked = engine
        .compile_snapshot(
            engine
                .source_snapshot()
                .with_packages(dependency(&PackageId("pkg".into()), "demo")),
            root.unwrap(),
            &Default::default(),
        )
        .unwrap();
    let artifact = engine
        .emit_artifact(&checked, ArtifactOptions::default())
        .unwrap();
    let comparison = DefinitionContext::new().unwrap();
    let artifact = artifact
        .import_into(&comparison, &Default::default())
        .unwrap();
    let expected = echo_declaration(&comparison);
    assert_eq!(
        artifact
            .records()
            .program
            .modules
            .iter()
            .filter(|module| module.identity.package.0 == "pkg")
            .map(|m| m.identity.path[0].as_str())
            .collect::<Vec<_>>(),
        ["facade", "relay", "root"]
    );
    for module in &artifact.records().program.modules {
        if module.identity.path == ["root"] {
            assert_eq!(module.native_imports.len(), 1);
            assert_eq!(module.native_imports[0].instance.declaration, expected);
        } else if module.identity.package.0 == "pkg" {
            assert!(module.native_imports.is_empty());
        } else if module.identity.package.0 == "demo" {
            assert_eq!(module.native_declarations.len(), 1);
            let entry = &module.native_declarations[0];
            assert_eq!(entry.declaration, expected);
            let function = &entry.function;
            assert_eq!(
                function.implementation,
                CallableImplementation::Native(expected)
            );
            assert!(
                module
                    .public_items
                    .contains(&PublicItem::Function(function.clone()))
            );
            assert_eq!(function.return_type, Ty::Builtin(BuiltinType::I32));
            assert_eq!(function.params.len(), 1);
            assert_eq!(function.params[0].ty, Ty::Builtin(BuiltinType::I32));
            let policy = function.host_policy.as_ref().unwrap();
            assert_eq!(policy.passing, [HostPassingStyle::Owned]);
            assert_eq!(policy.effects, Default::default());
        }
    }
    for (encoded, jit) in [(false, false), (true, false), (true, true)] {
        let artifact = if encoded {
            KbcArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
                .unwrap()
        } else {
            artifact.clone()
        };
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        calls.lock().unwrap().clear();
        let wrong_calls = Arc::new(Mutex::new(Vec::new()));
        let incompatible_engine = echo_engine(true, wrong_calls.clone());
        let mut incompatible = incompatible_engine.runtime(context.clone());
        assert!(
            incompatible
                .load_program(
                    (Compilation::from_artifact(
                        artifact.clone(),
                        &Default::default(),
                        &Default::default()
                    )
                    .unwrap())
                    .program(),
                    LoadOptions::default()
                )
                .is_err()
        );
        assert!(wrong_calls.lock().unwrap().is_empty());
        let mut missing = KagariEngine::default().runtime(context.clone());
        assert!(
            missing
                .load_program(
                    (Compilation::from_artifact(
                        artifact.clone(),
                        &Default::default(),
                        &Default::default()
                    )
                    .unwrap())
                    .program(),
                    LoadOptions::default(),
                )
                .is_err()
        );
        let mut runtime = engine.runtime(context.clone());
        let loaded_program =
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let loaded = runtime
            .load_program(loaded_program.program(), LoadOptions::default())
            .unwrap();
        assert!(calls.lock().unwrap().is_empty());
        let mut backend =
            jit.then(|| kagari_codegen_cranelift::CraneliftBackend::for_host().unwrap());
        for _ in 0..2 {
            let report = if let Some(backend) = &mut backend {
                let prepared = {
                    let native_code = NativeCompiler::default().prepare(
                        &loaded_program,
                        ProgramEntry::Main,
                        backend,
                        &context.cancellation,
                    );
                    native_code.and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                }
                .unwrap();
                runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
            } else {
                runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
            }
            .unwrap();
            assert_eq!(report.return_value.as_i32().unwrap(), 5);
        }
        assert_eq!(*calls.lock().unwrap(), [1, 2, 3, 4, 1, 2, 3, 4]);
    }
}

#[test]
fn offline_declarations_compile_without_a_runtime_then_link_and_execute() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let engine = echo_engine(false, calls.clone());
    let checked = check(&engine, "demo", "host.kgr", "use demo::echo as call; use demo as api; fn main() -> i32 { call(api::echo(api::echo(39))) }").unwrap();
    let artifact = engine
        .emit_artifact(&checked, ArtifactOptions::default())
        .unwrap();
    let comparison = DefinitionContext::new().unwrap();
    let artifact = artifact
        .import_into(&comparison, &Default::default())
        .unwrap();
    let expected = echo_declaration(&comparison);
    let imports =
        &artifact.records().program.modules[artifact.records().program.root.index()].native_imports;
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].instance.declaration, expected);
    assert!(calls.lock().unwrap().is_empty());
    let artifact =
        KbcArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
            .unwrap();
    let context = ExecutionContext {
        ..Default::default()
    };
    let mut missing = KagariEngine::default().runtime(context.clone());
    assert!(
        missing
            .load_program(
                (Compilation::from_artifact(
                    artifact.clone(),
                    &Default::default(),
                    &Default::default()
                )
                .unwrap())
                .program(),
                LoadOptions::default(),
            )
            .is_err()
    );
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), LoadOptions::default())
        .unwrap();
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
    assert_eq!(*calls.lock().unwrap(), [39, 40, 41]);
}

#[test]
fn declared_host_calls_compile_but_cannot_run_in_scalar_constants() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let engine = echo_engine(false, calls.clone());
    assert!(
        check(
            &engine,
            "demo",
            "host.kgr",
            "use demo; fn main() -> i32 { demo::echo(7) }"
        )
        .is_ok()
    );
    let constant = check(
        &engine,
        "demo",
        "const.kgr",
        "use demo; const N: i32 = demo::echo(7); fn main() -> i32 { N }",
    );
    assert!(constant.is_err());
    assert!(calls.lock().unwrap().is_empty());
}
