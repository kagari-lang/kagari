//! Shared authored provider and source capture for task lifecycle fixtures.
use crate::{
    BytecodeArtifact,
    declaration_export::ModuleDecl,
    engine::{
        EngineConfig, KagariEngine,
        source::{CheckedModule, LegacyArtifactOptions},
        source_bindings::{NativeBindings, NativeTarget},
    },
    program::Compilation,
    runtime::tests::embedding::async_execution::Fixture,
};
use kagari_base::identity::{ModuleIdentity, PackageId};
use kagari_runtime::native::{
    adapter::Async,
    completion::{Completion, CompletionStatus},
    future::NativeStart,
    installation::source::HostRegistrations,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const REQUEST: &str =
    include_str!("../../../../../../tests/fixtures/embedding/async/request-provider.kgr");
const CALLER: &str = "async-suite";

pub(in crate::runtime::tests::embedding::async_execution) fn declaration(
    package: &str,
    path: &[&str],
    text: &str,
) -> ModuleDecl {
    ModuleDecl::from_source(ModuleIdentity::new(package, path).unwrap(), text).unwrap()
}

impl Fixture {
    pub(in crate::runtime::tests::embedding::async_execution) fn authored(
        text: &str,
        config: EngineConfig,
    ) -> Self {
        Self::with_authored(
            config,
            Vec::new(),
            Default::default(),
            |engine, packages| decode(engine, text, packages),
        )
    }

    pub(in crate::runtime::tests::embedding::async_execution) fn with_authored(
        config: EngineConfig,
        extra: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        prepare: impl FnOnce(&KagariEngine, PackageEnvironment) -> Compilation,
    ) -> Self {
        let cancel = Default::default();
        let request = declaration("test", &["async_sdk"], REQUEST);
        let mut request_binding = NativeBindings::new(&request);
        let starts = Arc::new(AtomicUsize::new(0));
        let cancels = Arc::new(AtomicUsize::new(0));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let (started, cancelled, send, recorded) = (
            starts.clone(),
            cancels.clone(),
            sent.clone(),
            inputs.clone(),
        );
        request_binding
            .bind::<Async<(i32,)>, i32>(
                NativeTarget::Function { name: "request" },
                move |(input,), completion: Completion<i32>| {
                    started.fetch_add(1, Ordering::SeqCst);
                    recorded.lock().unwrap().push(input);
                    match input {
                        0 => Ok(NativeStart::Ready(7)),
                        1 => {
                            assert_eq!(completion.complete(Ok(8)), CompletionStatus::Accepted);
                            Ok(NativeStart::pending())
                        }
                        _ => {
                            send.lock().unwrap().push(completion);
                            let cancelled = cancelled.clone();
                            Ok(NativeStart::cancellable(move || {
                                cancelled.fetch_add(1, Ordering::SeqCst);
                            }))
                        }
                    }
                },
            )
            .unwrap();
        let mut bindings = vec![request_binding];
        for binding in extra {
            bindings.push(binding);
        }
        let declarations = bindings
            .iter()
            .map(|binding| binding.declaration().clone())
            .collect::<Vec<_>>();
        let owners = declarations
            .iter()
            .map(|decl| decl.identity().package().as_str());
        let providers = package_scopes(owners);
        let mut builder = KagariEngine::builder().unwrap();
        builder.config(config);
        builder
            .install_standard_and_providers(
                None,
                &declarations,
                PackageEnvironment::new(providers.clone()).unwrap(),
                bindings,
                host,
                &cancel,
            )
            .unwrap();
        let engine = builder.build().unwrap();
        let program = prepare(&engine, caller_packages(providers));
        let mut runtime = engine.runtime(Default::default());
        let module = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        Self {
            engine,
            runtime,
            module,
            program,
            starts,
            cancels,
            sent,
            inputs,
        }
    }
}

fn package_scopes<'a>(
    owners: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<PackageId, PackageScope> {
    owners
        .into_iter()
        .map(|name| (PackageId::new(name), PackageScope::default()))
        .collect()
}

fn caller_packages(mut providers: BTreeMap<PackageId, PackageScope>) -> PackageEnvironment {
    let dependency_aliases = providers
        .keys()
        .map(|owner| (owner.as_str().to_owned(), owner.clone()))
        .collect();
    providers.insert(
        PackageId::new(CALLER),
        PackageScope {
            dependency_aliases,
            ..Default::default()
        },
    );
    PackageEnvironment::new(providers).unwrap()
}

pub(in crate::runtime::tests::embedding::async_execution) fn check(
    engine: &KagariEngine,
    name: &str,
    text: &str,
    packages: PackageEnvironment,
) -> CheckedModule {
    let module = ModuleIdentity::root(CALLER);
    let cancel = Default::default();
    let source = SourceDatabase::default()
        .replace_captured(
            vec![CapturedSource {
                key: format!("memory://{name}"),
                display_name: name.into(),
                module: module.clone(),
                text: text.into(),
            }],
            packages,
            &cancel,
        )
        .unwrap();
    let file = source.module(&module).unwrap().id();
    let source = engine
        .prepare_snapshot(source, [module.package()], &cancel)
        .unwrap();
    engine.compile_snapshot(source, file, &cancel).unwrap()
}

pub(in crate::runtime::tests::embedding::async_execution) fn replacement(
    engine: &KagariEngine,
    text: &str,
) -> Compilation {
    decode(engine, text, caller_packages(package_scopes(["test"])))
}

pub(in crate::runtime::tests::embedding::async_execution) fn decode(
    engine: &KagariEngine,
    text: &str,
    packages: PackageEnvironment,
) -> Compilation {
    decode_with_options(engine, text, packages, Default::default())
}

pub(in crate::runtime::tests::embedding::async_execution) fn decode_with_options(
    engine: &KagariEngine,
    text: &str,
    packages: PackageEnvironment,
    options: LegacyArtifactOptions,
) -> Compilation {
    let checked = check(engine, "async-script.kgr", text, packages);
    let artifact = engine.emit_artifact(&checked, options).unwrap();
    let bytes = artifact.to_bytes().unwrap();
    let artifact = BytecodeArtifact::from_bytes(&bytes).unwrap();
    let program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    assert!(program.program().bytecode().source_package().is_none());
    program
}
