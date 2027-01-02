#![cfg(feature = "source")]

#[cfg(feature = "stdlib")]
#[path = "support/edit.rs"]
mod edit;
#[cfg(feature = "stdlib")]
#[path = "support/patch.rs"]
mod patch;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/stripped.rs"]
mod stripped;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/producer.rs"]
mod producer;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/fixed_library.rs"]
mod fixed_library;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/range_cancellation.rs"]
mod range_cancellation;

#[cfg(all(feature = "stdlib", feature = "serde"))]
#[path = "compact_composition/map_entry_record.rs"]
mod map_entry_record;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/language.rs"]
mod language;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/compaction.rs"]
mod compaction;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/ordering.rs"]
mod ordering;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/hash_layout.rs"]
mod hash_layout;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/domains.rs"]
mod domains;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/ergonomics.rs"]
mod ergonomics;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/enum_storage.rs"]
mod enum_storage;

#[cfg(all(
    feature = "stdlib",
    any(feature = "std-time", feature = "std-bytes", feature = "std-digest")
))]
#[path = "compact_composition/utilities.rs"]
mod utilities;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/btree.rs"]
mod btree;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/ordered.rs"]
mod ordered;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/priority.rs"]
mod priority;

#[cfg(feature = "stdlib")]
#[path = "compact_composition/products.rs"]
mod products;

#[cfg(feature = "stdlib")]
use kagari::engine::source::standard;
use kagari::{
    Engine as SdkEngine, Error, Runtime,
    engine::{
        core_engine,
        source::{ArtifactOptions, SourceSession, export, prepare},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_derive::KagariValue;
#[cfg(feature = "stdlib")]
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
#[cfg(feature = "stdlib")]
use kagari_package::{modules::VirtualSources, project::ProjectInputs};
#[cfg(feature = "stdlib")]
use kagari_runtime::compact::DebugPoint;
#[cfg(feature = "stdlib")]
use kagari_runtime::compact::Engine;
use kagari_runtime::{
    compact::{
        BindError, CompactProviders, DriveStatus, HostPackage, InstallError, LinkError, NativeCtx,
        NativeFault, NativeFn, NativeLinkFault, RecordSchema, ReflectionAccessError, RuntimeLimits,
        StringRoot, StructBindError, ValType, Value, gc_stress::Schedule, typed,
    },
    error::RuntimeErrorKind,
};
#[cfg(feature = "stdlib")]
use kagari_source::source_database::SourceLayer;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase},
};
#[cfg(feature = "stdlib")]
use kagari_stdlib::{io, portable};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    language::binding::range_declaration,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
#[cfg(feature = "stdlib")]
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};
use std::{num::NonZeroU64, slice};

struct Number;

impl NativeFn for Number {
    type Args = (i32,);
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (value,): (i32,)) -> Result<i32, NativeFault> {
        Ok(value + 1)
    }
}

#[test]
fn authored_provider_sources_and_native_installation_are_independent() {
    let cancel = CancellationToken::default();
    let selected = PackageId::new("registered");
    let module = ModuleIdentity::root(selected.clone());
    let binding = binding_id(&module, "number").unwrap();
    let scalar = Ty::builtin(BuiltinType::I32);
    let contract = ExecutableModule {
        identity: module.clone(),
        native_declarations: vec![NativeDeclaration {
            declaration: binding.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "number".into(),
                    params: vec![Param {
                        name: "value".into(),
                        ty: scalar.clone(),
                        mutable: false,
                    }],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: scalar,
                },
                implementation: CallableImplementation::Native(binding.clone()),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let app = PackageId::new("app");
    let packages = PackageEnvironment::new(
        [
            (selected.clone(), PackageScope::default()),
            (
                app.clone(),
                PackageScope {
                    dependency_aliases: [("provider".into(), selected)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |name: &str, owner: ModuleIdentity, text: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: name.into(),
                    display_name: name.into(),
                    module: owner,
                    text: text.into(),
                }],
                packages.clone(),
                &cancel,
            )
            .unwrap()
    };
    let configured = capture(
        "number.kgr",
        module,
        include_str!("fixtures/authored_providers/number.kgr"),
    );
    let root = ModuleIdentity::root(app);
    let application = capture(
        "number_caller.kgr",
        root.clone(),
        include_str!("fixtures/authored_providers/number_caller.kgr"),
    );
    let entry = application.module(&root).unwrap().id();
    let bytes = {
        let session = SourceSession::core(None, &cancel)
            .unwrap()
            .with_providers(configured, vec![contract.clone()], &cancel)
            .unwrap();
        let checked = session
            .compile_snapshot(application, entry, &cancel)
            .unwrap();
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };

    let (verified, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let core = core_engine(&cancel).unwrap();
    assert!(matches!(core.link(verified, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Missing })
        if declaration == binding));
    // The same scalar bank is not evidence for the declared signed result.
    assert!(matches!(
        HostPackage::install(std::slice::from_ref(&contract), &cancel, |package| {
            package.bind_native(&binding, |value: i32| value as u32)
        }),
        Err(InstallError::Native { declaration, source: NativeLinkFault::Mismatch })
            if declaration == binding
    ));
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        &[contract],
        &cancel,
        |package| package.bind_native(&binding, typed::<Number>()),
    )
    .unwrap();
    let (verified, _) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    let program = engine.link(verified, &cancel).unwrap();
    let value = program
        .runtime(Default::default())
        .run_entry_with_cancel(&cancel)
        .unwrap();
    assert_eq!(value.scalar::<i32>(), Some(42));
}

#[test]
fn bundled_core_compiles_for_independent_source_free_engine() {
    let cancel = CancellationToken::default();
    let bytes = {
        let session = SourceSession::core(None, &cancel).unwrap();
        let checked = session
            .compile_source(SourceFile::new(
                "memory://compact-source-export.kgr",
                include_str!("fixtures/compact-source-export.kgr"),
            ))
            .unwrap();
        let snapshot = session.prepare_session_snapshot(&cancel).unwrap();
        assert!(
            !snapshot
                .package_ids()
                .iter()
                .any(|id| id.as_str() == "kagari-std")
        );
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };

    let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let engine = core_engine(&cancel).unwrap();
    let program = engine.link(program, &cancel).unwrap();
    // The fixture traps if the actual Core String::len call does not return 2.
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<()>(),
        Some(())
    );
}

#[test]
fn compact_source_reload_preserves_old_async_body_and_relowers_its_current_target() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let engine = SdkEngine::builder().build().unwrap();
    let uri = "memory://compact-source-reload.kgr";
    let before = include_str!("fixtures/compact-source-reload-before.kgr");
    let after = include_str!("fixtures/compact-source-reload-after.kgr");
    let checked = session
        .compile_source(SourceFile::new(uri, before))
        .unwrap();
    let shared = engine.compile(before).unwrap();
    let mut actor = shared.actor();
    let factory = shared.bind_async::<(), i32>("work").unwrap();
    let old = actor.submit_with_cancel(factory, (), &cancel).unwrap();
    assert!(old.outcome().is_none());

    let candidate = session
        .check_file_replacement(&checked, uri.into(), after.into(), &cancel)
        .unwrap();
    assert_eq!(
        session
            .source_snapshot()
            .module(checked.module_identity())
            .unwrap()
            .text(),
        before
    );
    let ordinary = prepare(&candidate, &Default::default()).unwrap();
    assert!(
        !ordinary
            .program()
            .functions
            .iter()
            .any(|f| f.identity.declaration.name() == Some("retained"))
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        shared
            .reload_source_with_cancel(after, &cancelled)
            .unwrap_err()
            .is_cancelled()
    );
    shared.reload_source_with_cancel(after, &cancel).unwrap();
    assert!(old.outcome().is_none());

    let fresh = actor.submit_with_cancel(factory, (), &cancel).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(old.outcome().unwrap().result().unwrap(), 42);
    assert_eq!(fresh.outcome().unwrap().result().unwrap(), 100);
}

#[cfg(feature = "stdlib")]
#[test]
fn bundled_sdk_integrates_file_project_and_exact_memory_entry() {
    let cancel = CancellationToken::default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = root.join("tests/fixtures/compact-entry-composition.kgr");
    let text = fs::read_to_string(&path).unwrap();
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&messages);
    let output = io::bindings(move |text, suffix| {
        sink.lock().unwrap().push((text.to_owned(), suffix));
        Ok(())
    });
    let (source, engine): (_, Engine) = standard(output, root.to_str(), &cancel).unwrap();
    let mut options = ArtifactOptions::default();
    options.lowering.cancel = cancel.clone();

    let file = source
        .analyze_source(SourceFile::new(path.to_str().unwrap(), &text), &cancel)
        .unwrap()
        .check(&cancel)
        .unwrap();
    assert!(file.package_inputs().is_none());
    let file = prepare(&file, &options.lowering).unwrap();

    let tree = VirtualSources::new(
        [
            (
                "Kagari.toml".into(),
                Arc::from("[package]\nname = 'composition'\nversion = '1.0.0'\n"),
            ),
            ("src/lib.kgr".into(), Arc::from(text.as_str())),
        ],
        &cancel,
    )
    .unwrap()
    .with_source_id("tests/compact-composition")
    .unwrap();
    let project = ProjectInputs::load(&tree, "", &Default::default(), &cancel).unwrap();
    let inputs = project.programs().values().next().unwrap();
    let checked = source.compile_package(inputs, &cancel).unwrap();
    assert_eq!(
        checked.package_inputs().unwrap().fingerprint(),
        inputs.fingerprint()
    );
    let fingerprint = source.package_fingerprint(inputs, &cancel).unwrap();
    assert_eq!(checked.package_fingerprint(), Some(fingerprint.as_str()));
    let project = prepare(&checked, &options.lowering).unwrap();
    drop(checked);

    let browser = source.new_session();
    let uri = "memory://main.kgr";
    let root = browser
        .set_source(uri, text.clone(), SourceLayer::Base)
        .unwrap();
    let snapshot = browser.prepare_session_snapshot(&cancel).unwrap();
    browser
        .set_source(uri, String::new(), SourceLayer::Overlay)
        .unwrap();
    let checked = browser.compile_snapshot(snapshot, root, &cancel).unwrap();
    assert!(checked.package_fingerprint().is_none());
    let memory = prepare(&checked, &options.lowering).unwrap();
    options.retain_source = true;
    let bytes = export(&checked, options)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop((source, browser, checked));

    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let package = artifact.source_package().unwrap();
    let document = package
        .documents
        .iter()
        .find(|document| document.uri == uri)
        .unwrap();
    assert_eq!(document.text, text);
    assert_eq!(
        package.executable_fingerprint,
        artifact.executable_fingerprint(&cancel).unwrap()
    );
    assert!(messages.lock().unwrap().is_empty());

    for seal in [file, project] {
        let program = engine.link(seal, &cancel).unwrap();
        let mut runtime = program.runtime(RuntimeLimits::default());
        assert_eq!(
            runtime
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
    }
    let program = engine.link(memory, &cancel).unwrap();
    let mut runtime = program.runtime(RuntimeLimits::default());
    let entry = runtime.start_entry_with_cancel(&cancel).unwrap();
    assert!(entry.outcome().is_none());
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        entry.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(42)
    );
    assert_eq!(
        *messages.lock().unwrap(),
        vec![("compact entry".to_owned(), "\n"); 3]
    );
}

#[cfg(feature = "stdlib")]
#[test]
fn never_preserves_effects_and_releases_resources_on_traps_and_cancellation() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "never-effects.kgr",
            include_str!("fixtures/language/never/never-effects.kgr"),
        ))
        .unwrap();
    let artifact = export(&checked, ArtifactOptions::default()).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let (decoded, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());

    let without_output = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let cold = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(matches!(
        without_output.link(cold.into_parts().0, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Missing })
            if declaration.module().segments().eq(["io"])
    ));
    let effects = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&effects);
    let output = io::bindings(move |message, suffix| {
        sink.lock().unwrap().push((message.to_owned(), suffix));
        Ok(())
    });
    let with_output = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
    .into_engine();
    for executable in [artifact.into_parts().0, decoded] {
        effects.lock().unwrap().clear();
        let program = with_output.link(executable, &cancel).unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        assert!(effects.lock().unwrap().is_empty(), "linking must not write");
        let forever = program.bind_async::<(), i32>("forever").unwrap();
        let healthy = program.bind::<(), i32>("healthy").unwrap();
        // Repeat under a small heap limit so leaked arrays from trapped calls
        // are detectable through the ordinary public entry.
        for iteration in 1..=64 {
            let Err(error) = actor.run_entry_with_cancel(&cancel) else {
                panic!("expected the original arithmetic trap");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some("fail")
            );
            assert_eq!(effects.lock().unwrap().len(), iteration);

            if EXECUTION_CANCELLATION {
                let task = actor.submit_with_cancel(forever, (), &cancel).unwrap();
                let target = task.debug_target();
                let mut steps = 0;
                assert_eq!(
                    actor
                        .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
                            assert!(point.is_for(target));
                            steps += 1;
                            if steps == 20 {
                                task.cancel();
                            }
                        })
                        .unwrap(),
                    DriveStatus::Idle
                );
                assert!(steps >= 20, "cancellation must reach the running loop");
                assert_eq!(
                    task.outcome().unwrap().result().unwrap_err().kind(),
                    RuntimeErrorKind::Cancelled
                );
            }
            assert_eq!(actor.call_with_cancel(healthy, (), &cancel).unwrap(), 42);
        }
        assert!(
            effects
                .lock()
                .unwrap()
                .iter()
                .all(|(message, suffix)| { message == "before 20" && suffix.is_empty() })
        );
    }
    if EXECUTION_CANCELLATION {
        println!("KAGARI-COVERED effects language/never/never-effects.kgr");
    }
}

#[cfg(feature = "stdlib")]
#[test]
fn output_requires_explicit_io_installation() {
    let cancel = Default::default();
    let bare = SourceSession::core(None, &cancel).unwrap();
    for (source, missing) in [
        (r#"fn main() { print("first"); }"#, "print"),
        ("use std::io::print; fn main() {}", "std::io::print"),
    ] {
        let error = bare
            .compile_source(SourceFile::new("missing-output.kgr", source))
            .expect_err("the bare engine should not provide output");
        let Some(report) = error.diagnostics() else {
            panic!("expected structured name resolution diagnostics, got {error:?}");
        };
        let diagnostics = report.records();
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "E0101"
                    && diagnostic.message == format!("unknown name `{missing}`")
            }),
            "{diagnostics:?}"
        );
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = || {
        let capture = events.clone();
        io::bindings(move |message, suffix| {
            capture.lock().unwrap().push((message.to_owned(), suffix));
            Ok(())
        })
    };
    let (session, engine) = standard(sink(), None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "explicit-output.kgr",
            include_str!("fixtures/embedding/host/explicit-output.kgr"),
        ))
        .expect("the explicitly installed I/O provider should expose both functions");
    let bytes = export(&checked, ArtifactOptions::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let decode = || {
        let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
            .expect("portable decoding does not need a sink")
            .into_parts();
        assert!(source.is_none());
        program
    };
    let Err(error) = core_engine(&cancel).unwrap().link(decode(), &cancel) else {
        panic!("linked the decoded program without an output provider");
    };
    assert!(
        matches!(&error, LinkError::NativeImport { declaration, source: NativeLinkFault::Missing }
            if declaration.module().segments().eq(["io"])),
        "{error}"
    );

    let program = engine.link(decode(), &cancel).unwrap();
    assert!(events.lock().unwrap().is_empty(), "loading must not write");
    program
        .runtime(Default::default())
        .run_entry_with_cancel(&cancel)
        .unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        [("first".to_owned(), ""), ("second".to_owned(), "\n")]
    );
}

#[test]
fn compile_failures_return_structured_diagnostics() {
    let source = SourceSession::core(None, &CancellationToken::default()).unwrap();
    let error = source
        .compile_source(SourceFile::new("bad.kgr", "fn main( -> i32 { 1 }"))
        .expect_err("parse failure should be structured");

    let diagnostics = error.diagnostics().expect("parse diagnostics").records();
    assert!(!diagnostics.is_empty());
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.code.is_empty())
    );
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.is_empty())
    );
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E0039"
                && diagnostic.slug == Some("expected-function-parameter-list-end"))
    );
}

#[test]
fn analysis_failures_return_structured_diagnostics() {
    let source = SourceSession::core(None, &CancellationToken::default()).unwrap();
    let error = source
        .compile_source(SourceFile::new(
            "bad_type.kgr",
            "fn main() -> Missing { 1 }",
        ))
        .expect_err("analysis failure should be structured");

    let update = Error::from(error);
    let diagnostics = update.diagnostics().expect("type diagnostics").records();
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E0113")
    );
}

#[test]
fn synchronous_entry_reload_preserves_dedicated_installations_and_call_cancellation() {
    let cancel = CancellationToken::default();
    let program = SdkEngine::builder()
        .build()
        .unwrap()
        .compile("fn main() -> i32 { 1 }")
        .unwrap();
    let mut dedicated = program.fixed_actor();
    let mut actor = program.actor();
    let value = |actor: &mut Runtime| {
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>()
    };
    assert_eq!(value(&mut actor), Some(1));
    program.reload_source("fn main() -> i32 { 2 }").unwrap();

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let Err(error) = actor.run_entry_with_cancel(&cancelled) else {
        panic!("the entry ignored the cancellation supplied for this call");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    assert_eq!(value(&mut actor), Some(2));
    assert_eq!(value(&mut dedicated), Some(1));
}

#[test]
fn source_free_shared_operator_contract_executes() {
    let cancel = CancellationToken::default();
    let source = SourceSession::core(None, &cancel).unwrap();
    let checked = source
        .compile_source(SourceFile::new(
            "memory://compact-shared-operators.kgr",
            include_str!("fixtures/compact-shared-operators.kgr"),
        ))
        .unwrap();
    let bytes = export(&checked, ArtifactOptions::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop(checked);
    drop(source);
    let (verified, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = core_engine(&cancel)
        .unwrap()
        .link(verified, &cancel)
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    for _ in 0..128 {
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
    }
}

#[test]
fn portable_exports_retain_relative_paths_and_nominal_fields_without_source() {
    let cancel = CancellationToken::default();
    let source = SourceSession::core(None, &cancel).unwrap();
    let checked = source
        .compile_source(SourceFile::new(
            "memory://compact-portable-exports.kgr",
            include_str!("fixtures/compact-portable-exports.kgr"),
        ))
        .unwrap();
    let bytes = export(&checked, ArtifactOptions::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop(checked);
    drop(source);
    let (verified, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = core_engine(&cancel)
        .unwrap()
        .link(verified, &cancel)
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16 * 1024,
        ..Default::default()
    });
    let functions = [
        "declaration_patterns",
        "default_update_values",
        "bound_interface_values",
        "transparent_alias_values",
        "fixed_array_construction",
    ]
    .map(|entry| program.bind::<(), i32>(entry).unwrap());
    for _ in 0..128 {
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
        for entry in functions {
            assert_eq!(actor.call_with_cancel(entry, (), &cancel).unwrap(), 42);
        }
    }

    const CELLS: &str = "host_api::cells";
    let path = |name: &str| format!("{CELLS}::{name}");
    let root = program.bind::<(), i32>("answer").unwrap();
    let nested = program.bind::<(), i32>(&path("answer")).unwrap();
    assert_eq!(actor.call_with_cancel(root, (), &cancel).unwrap(), -1);
    assert_eq!(actor.call_with_cancel(nested, (), &cancel).unwrap(), 42);
    assert!(matches!(
        program.bind::<(), i32>("alias_model::answer"),
        Err(BindError::Missing)
    ));

    let root = program.bind_async::<(), i32>("answer_async").unwrap();
    let nested = program
        .bind_async::<(), i32>(&path("answer_async"))
        .unwrap();
    let root = actor.submit_with_cancel(root, (), &cancel).unwrap();
    let nested = actor.submit_with_cancel(nested, (), &cancel).unwrap();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(root.outcome().unwrap().result().unwrap(), -1);
    assert_eq!(nested.outcome().unwrap().result().unwrap(), 42);

    let make = program
        .bind_struct_as::<()>(&path("make_cell"), &path("SharedCell"), &[])
        .unwrap();
    let unused = program.public_type(&path("UnusedCell"), &[]).unwrap();
    assert!(
        unused
            .fields
            .iter()
            .any(|field| field.name == "value" && field.ty == Ty::builtin(BuiltinType::I32))
    );
    assert!(matches!(
        program.bind_struct_as::<()>(&path("make_cell"), &path("UnusedCell"), &[]),
        Err(StructBindError::Function(BindError::Signature))
    ));
    let cell = actor.call_struct_with_cancel(&make, (), &cancel).unwrap();
    assert_eq!(
        actor
            .reflect_get_field::<i32>(&cell, "value", &cancel)
            .unwrap(),
        42
    );
    actor
        .reflect_set_field::<i32>(&cell, "value", 43, &cancel)
        .unwrap();
    assert_eq!(
        actor
            .reflect_get_field::<i32>(&cell, "value", &cancel)
            .unwrap(),
        43
    );
}

#[derive(KagariValue)]
struct RangeFull {}

impl RecordSchema for RangeFull {
    fn declaration() -> DefinitionId {
        range_declaration(RangeKind::Full)
    }
}

#[test]
fn stripped_range_exports_keep_actor_local_readonly_endpoints() {
    let cancel = CancellationToken::default();
    let bytes = SdkEngine::builder()
        .build()
        .unwrap()
        .export_bytes(include_str!("fixtures/embedding/host/range-exports.kgr"))
        .unwrap();
    let load = || {
        let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
        assert!(artifact.source_package().is_none());
        artifact.into_parts().0
    };
    let program = core_engine(&cancel).unwrap().link(load(), &cancel).unwrap();
    let make = program.function("between").unwrap();
    let upper = program.function("upper").unwrap();
    let range = |kind, arguments| {
        Ty::value_struct(NominalTy {
            declaration: range_declaration(kind),
            arguments,
            associated_types: Default::default(),
        })
    };
    let text = Ty::builtin(BuiltinType::String);
    let span = program.public_type("TextRange", &[]).unwrap();
    assert_eq!(span.ty, range(RangeKind::Exclusive, vec![text.clone()]));
    assert_eq!(make.return_type(), &ValType::Struct(span.ty));
    assert_eq!(upper.params(), slice::from_ref(make.return_type()));
    assert_eq!(span.fields.len(), 2);
    for (field, name) in span.fields.iter().zip(["start", "end"]) {
        assert_eq!(field.name, name);
        assert_eq!(field.ty, text);
        assert!(!field.mutable);
    }

    let mut actor = program.runtime(Default::default());
    let args = [actor
        .call_dynamic(
            &make,
            &[Value::String("left".into()), Value::String("right".into())],
        )
        .unwrap()];
    // Neither endpoint is a script literal or separately rooted by Rust.
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    let inclusive = program.function("inclusive").unwrap();
    let other = actor.call_dynamic(&inclusive, &[]).unwrap();
    assert!(actor.gc_stress_statistics().unwrap().completed > 0);
    assert_eq!(
        actor.call_dynamic(&upper, &[other]).unwrap_err().kind(),
        RuntimeErrorKind::ArgumentTypeMismatch {
            index: 0,
            expected: make.return_type().clone(),
            actual: ValType::Struct(range(RangeKind::Inclusive, vec![text])),
        }
    );
    let Value::Struct(root) = &args[0] else {
        panic!("expected a rooted TextRange")
    };
    let start = actor
        .reflect_get_field::<StringRoot>(root, "start", &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&start).unwrap(), "left");
    assert!(matches!(
        actor.reflect_set_field::<StringRoot>(root, "end", &start, &cancel),
        Err(ReflectionAccessError::ReadOnly)
    ));
    let mut foreign = program.runtime(Default::default());
    assert_eq!(
        foreign.call_dynamic(&upper, &args).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert!(matches!(actor.call_dynamic(&upper, &args).unwrap(), Value::String(s) if s == "right"));

    // An alias alone retains the exact zero-field layout. A missing layout
    // would also yield RecordSchema, but would not prove the category check.
    let full = program.public_type("Everything", &[]).unwrap();
    assert_eq!(full.ty, range(RangeKind::Full, vec![]));
    assert!(full.fields.is_empty());
    let (writable, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        &[],
        &cancel,
        |package| package.bind_derived_record::<RangeFull, RangeFull>(),
    )
    .unwrap();
    assert!(matches!(
        writable.link(load(), &cancel),
        Err(LinkError::RecordSchema(id)) if id == RangeFull::declaration()
    ));
}

#[test]
fn source_free_residuals_preserve_the_converted_error_payload() {
    const URI: &str = "compact-residuals.kgr";
    const SOURCE: &str = include_str!("fixtures/compact-residuals.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(URI, SOURCE))
        .unwrap();
    let bytes = export(&checked, ArtifactOptions::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    drop(checked);
    drop(session);
    let (product, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let program = core_engine(&cancel)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let residuals = program.bind::<(), i32>("standard_residual_values").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8192,
        ..Default::default()
    });
    for _ in 0..128 {
        assert_eq!(actor.call_with_cancel(residuals, (), &cancel).unwrap(), 42);
        let returned = actor.run_entry_with_cancel(&cancel).unwrap();
        let failure = actor.entry_failure(&returned).unwrap().expect("outer Err");
        assert_eq!(failure.payload.scalar::<i64>(), Some(42));
    }
}
