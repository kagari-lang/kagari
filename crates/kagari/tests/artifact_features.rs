//! The same portable artifact is consumed with source, native, or neither feature.
#[cfg(feature = "stdlib")]
#[path = "artifact_features/fixture_source.rs"]
mod fixture_source;

#[cfg(feature = "native")]
use kagari::context::JitPolicy;
#[cfg(feature = "native")]
use kagari::program::Compilation;
#[cfg(feature = "native")]
use kagari::program::native::NativeCompiler;
use kagari::{context::ExecutionContext, program::Program, runtime::Runtime};
use kagari_bytecode::{artifact::KbcArtifact, program::verify_program};
use kagari_runtime::{
    RuntimeConfig,
    error::RuntimeErrorKind,
    module::{InstalledProgram, entry::ProgramEntry},
    native::{
        catalog::DeclarationCatalog, conversion::context::ConversionContext, module::NativeModule,
        objects::Object,
    },
    reload::ReloadValidationError,
};
use kagari_stdlib::portable;
use kagari_types::ty::{Ty, TyKind};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use std::{fs, path::Path, sync::OnceLock};

// Share application code with the emitter while compiling without its frontend.
// Application-owned managed payload results cross the portable artifact boundary.
#[cfg(feature = "source")]
#[path = "artifact_features/native_results.rs"]
mod native_results;

// Public Host interface contracts exercise decoded/source and Native boundaries.
#[cfg(all(feature = "source", feature = "native"))]
#[path = "artifact_features/host_interfaces.rs"]
mod host_interfaces;

#[path = "support/native_enums.rs"]
mod native_enums;
#[path = "support/native_provider.rs"]
mod provider;
#[path = "support/try_carrier.rs"]
mod try_carrier;
// A structurally consistent forgery must still fail installed-contract linking.
#[path = "support/provider_contracts.rs"]
mod contracts;

#[path = "artifact_features/async_tasks.rs"]
mod async_tasks;
#[cfg(any(feature = "stdlib", not(feature = "source")))]
#[path = "artifact_features/reverse_conversions.rs"]
mod reverse_conversions;

fn fixture_runtime(
    config: RuntimeConfig,
    drops: Arc<AtomicUsize>,
    context: ExecutionContext,
) -> Runtime {
    let cancel = Default::default();
    let mut runtime = portable::installation(None, &cancel)
        .unwrap()
        .runtime(config);
    runtime.set_default_context(context);
    // The application artifact supplies no declarations or adapters for installation.
    let core = DeclarationCatalog::default()
        .with_builtin_core(&cancel)
        .unwrap();
    NativeModule::install_all(
        &[
            provider::module(&core, drops),
            native_enums::module().unwrap(),
            try_carrier::module(&core).unwrap(),
        ],
        &mut runtime,
    )
    .unwrap();
    runtime
}

fn artifact_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let path = workspace.join("target/fixtures/feature_artifact.kbc");
        fs::read(path).expect(
            "emit feature_artifact.kbc with regenerate_feature_artifact --features stdlib first",
        )
    })
}

fn artifact() -> KbcArtifact {
    KbcArtifact::from_bytes(artifact_bytes()).unwrap()
}

// Publication owns warmed constants/preparation independently of execution roots.
// Replacing it with the same verified product isolates cleanup from those caches.
fn replace_with_cold_publication(
    runtime: &mut Runtime,
    loaded: &InstalledProgram,
    program: &Program,
) {
    runtime
        .program(loaded)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(program, &Default::default()))
        .and_then(|candidate| runtime.replace_program(loaded, &candidate, Default::default()))
        .unwrap();
    runtime.collect_garbage().unwrap();
}

#[test]
fn portable_artifact_executes_without_source_compilation() {
    let program =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    assert!(program.bytecode().source_package().is_none());
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = fixture_runtime(config, Default::default(), context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for entry in [
        ProgramEntry::Main,
        ProgramEntry::Export("declaration_patterns"),
        ProgramEntry::Export("default_update_values"),
        ProgramEntry::Export("bound_interface_values"),
        ProgramEntry::Export("transparent_alias_values"),
    ] {
        let result = runtime.execute(&loaded, entry, &[], &context).unwrap();
        assert_eq!(result.return_value.as_i32(), Some(42), "{entry:?}",);
        drop(result);
        runtime.collect_garbage().unwrap();
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations,
            "{entry:?}"
        );
        assert_eq!(
            runtime.resources().counters().current_call_depth,
            0,
            "{entry:?}",
        );
        assert!(!runtime.is_quarantined(), "{entry:?}");
    }

    // The decoded export graph, not frontend state or a root-reset adapter, owns
    // relative lookup through a namespace-only facade into a private item owner.
    let facade = runtime.module(&loaded.root(), "host_api").unwrap();
    let cells = runtime.module(&facade, "cells").unwrap();
    assert!(runtime.module(&loaded.root(), "alias_model").is_err());
    let root_answer = runtime
        .bind_function::<(), i32>(&loaded.root(), "answer")
        .unwrap();
    let answer = runtime.bind_function::<(), i32>(&cells, "answer").unwrap();
    assert_eq!(runtime.call(&root_answer, ()).unwrap(), -1);
    assert_eq!(runtime.call(&answer, ()).unwrap(), 42);
    let executor = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let root_async = runtime
        .bind_async_function::<(), i32>(&loaded.root(), "answer_async")
        .unwrap();
    let answer_async = runtime
        .bind_async_function::<(), i32>(&cells, "answer_async")
        .unwrap();
    assert_eq!(
        executor
            .block_on(runtime.call_async(&root_async, ()).unwrap())
            .unwrap(),
        -1
    );
    assert_eq!(
        executor
            .block_on(runtime.call_async(&answer_async, ()).unwrap())
            .unwrap(),
        42
    );

    let closed = runtime.bind_type(&cells, "SharedCell", &[]).unwrap();
    let field = runtime.bind_field::<i32>(&closed, "value").unwrap();
    let make = runtime
        .bind_function::<(), Object>(&cells, "make_cell")
        .unwrap();
    let cell = runtime.call(&make, ()).unwrap();
    assert_eq!(runtime.get(&cell, &field).unwrap(), 42);
    runtime.set(&cell, &field, 43).unwrap();
    assert_eq!(runtime.get(&cell, &field).unwrap(), 43);
    let unused = runtime.bind_type(&cells, "UnusedCell", &[]).unwrap();
    runtime.bind_field::<i32>(&unused, "value").unwrap();
    // A structurally identical, different nominal layout cannot access this cell.
    let wrong_field = runtime.bind_field::<i32>(&unused, "value").unwrap();
    assert!(runtime.get(&cell, &wrong_field).is_err());
    assert_eq!(runtime.get(&cell, &field).unwrap(), 43);
    drop((
        cell,
        closed,
        field,
        make,
        unused,
        wrong_field,
        root_answer,
        answer,
        root_async,
        answer_async,
    ));
    replace_with_cold_publication(&mut runtime, &loaded, &program);
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
}

#[test]
fn source_free_shared_operator_contract_executes() {
    let program =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = fixture_runtime(config, Default::default(), context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let result = runtime
        .execute(&loaded, "shared_operator_values", &[], &context)
        .unwrap();
    assert_eq!(result.return_value.as_i32(), Some(42));
    drop(result);
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    assert_eq!(runtime.resources().counters().current_call_depth, 0);
    assert!(!runtime.is_quarantined());
}

#[test]
fn source_free_native_bindings_execute_and_release_scopes() {
    let program =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = fixture_runtime(config, Default::default(), context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for _ in 0..3 {
        for entry in ["required_methods", "fixed_array_construction"] {
            assert_eq!(
                runtime
                    .execute(&loaded, entry, &[], &context)
                    .unwrap()
                    .return_value
                    .as_i32(),
                Some(42)
            );
        }
        runtime.collect_garbage().unwrap();
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations
        );
        assert_eq!(runtime.resources().counters().current_call_depth, 0);
        assert!(!runtime.is_quarantined());
        // Release the version's constant roots before checking for leaked native
        // scopes/results; the replacement cache has not been materialized.
        replace_with_cold_publication(&mut runtime, &loaded, &program);
        assert_eq!(runtime.gc_stats().objects, baseline.objects);
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

#[test]
fn source_free_native_enums_retain_nested_payloads() {
    let program =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = fixture_runtime(config, Default::default(), Default::default());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for _ in 0..3 {
        assert_eq!(
            runtime
                .execute(&loaded, "native_enum_values", &[], &Default::default())
                .unwrap()
                .return_value
                .as_i32(),
            Some(42)
        );
        runtime.collect_garbage().unwrap();
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations
        );
        runtime.collect_garbage().unwrap();
        replace_with_cold_publication(&mut runtime, &loaded, &program);
        assert_eq!(runtime.gc_stats().objects, baseline.objects);
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations
        );
    }
}

#[test]
fn source_free_try_carriers_execute_with_selected_residual_calls() {
    let prepared =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = fixture_runtime(config, Default::default(), Default::default());
    let loaded = runtime.load_program(&prepared, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for entry in ["native_propagation_values", "standard_residual_values"] {
        for _ in 0..3 {
            assert_eq!(
                runtime
                    .execute(&loaded, entry, &[], &Default::default())
                    .unwrap()
                    .return_value
                    .as_i32(),
                Some(42)
            );
            runtime.collect_garbage().unwrap();
            assert_eq!(
                runtime.gc_stats().root_registrations,
                baseline.root_registrations
            );
            assert_eq!(runtime.resources().counters().current_call_depth, 0);
            runtime.collect_garbage().unwrap();
            replace_with_cold_publication(&mut runtime, &loaded, &prepared);
            assert_eq!(runtime.gc_stats().objects, baseline.objects);
            assert_eq!(
                runtime.gc_stats().root_registrations,
                baseline.root_registrations
            );
        }
    }
}

#[test]
fn source_free_native_imports_reject_forged_signatures() {
    let artifact = editable_artifact();
    for corrupt in 0..3 {
        let mut program = artifact.program.clone();
        let import = program
            .modules
            .iter_mut()
            .flat_map(|module| &mut module.native_imports)
            .find(|import| match corrupt {
                0 => !import.signature.params.is_empty(),
                1 => import.binding.name() == Some("apply"),
                _ => {
                    matches!(
                        (import.signature.params.first())
                            .as_ref()
                            .map(|ty| ty.kind()),
                        Some(TyKind::Array(_))
                    ) && matches!((import.signature.result).kind(), TyKind::NativeObject(_))
                }
            })
            .unwrap();
        match corrupt {
            0 => import.signature.params.clear(),
            1 => {
                let TyKind::NativeObject(nominal) = import.signature.params[0].kind() else {
                    panic!("application payload receiver")
                };
                import.signature.params[0] = Ty::array(Box::new(nominal.arguments[0].clone()));
            }
            _ => import.signature.params[0] = import.signature.result.clone(),
        }
        assert!(
            KbcArtifact::from_program(program, Default::default(), &Default::default()).is_err(),
            "forgery {corrupt}"
        );
    }
}

#[cfg(feature = "stdlib")]
#[test]
fn portable_fixture_matches_source_emission() {
    let generated = fixture_source::emit(include_str!("fixtures/feature_artifact.kgr"));
    assert_eq!(generated.to_bytes().unwrap(), artifact_bytes());
}

#[cfg(feature = "native")]
#[test]
fn artifact_interprets_without_native_input_even_when_jit_is_enabled() {
    use kagari_codegen_cranelift::CraneliftBackend;
    use kagari_runtime::execution::{JitExecutionStatus, native::PreparedNativeEntry};
    let program =
        Compilation::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    assert!(!program.has_native_input());
    let context = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    };

    let mut runtime = fixture_runtime(Default::default(), Default::default(), context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    let prepared = NativeCompiler::default()
        .prepare(
            &program,
            ProgramEntry::Main,
            &mut CraneliftBackend::for_host().unwrap(),
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
        .unwrap();
    let PreparedNativeEntry::Unsupported { diagnostics, .. } = &prepared else {
        panic!("bytecode artifact must not supply input to a native backend");
    };
    assert_eq!(
        diagnostics,
        &["no retained native input from source compilation"]
    );
    let report = runtime
        .execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        .unwrap();
    assert_eq!(report.return_value.as_i32(), Some(42));
    assert_eq!(
        report.jit.unwrap().status,
        JitExecutionStatus::InterpreterFallback
    );
}

#[test]
fn source_free_application_payload_traces_closures_and_arrays() {
    let program =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = fixture_runtime(config, drops.clone(), context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let owner = runtime.select_program(&loaded).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for expected in 1..=3 {
        let result = runtime
            .execute(&loaded, "application_payload", &[], &context)
            .unwrap();
        let mut conversion = ConversionContext::new(&mut runtime, &owner).unwrap();
        assert_eq!(conversion.decode::<i32>(&result.return_value).unwrap(), 42);
        drop((conversion, result));
        runtime.collect_garbage().unwrap();
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations
        );
        assert_eq!(runtime.gc_stats().objects, baseline.objects);
        assert_eq!(drops.load(Ordering::SeqCst), expected);
        assert!(!runtime.is_quarantined());
    }
    let retained = runtime
        .execute(&loaded, "retained_handler", &[], &context)
        .unwrap()
        .return_value;
    runtime.collect_garbage().unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 3);
    drop(runtime);
    assert_eq!(
        drops.load(Ordering::SeqCst),
        4,
        "shutdown destroys a payload even while a Host lease remains"
    );
    let mut other = fixture_runtime(Default::default(), drops.clone(), context);
    let error = other
        .with_host_scope(|scope| scope.import(&retained).map(|_| ()))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(!other.is_quarantined());
    drop(retained);
    assert_eq!(
        drops.load(Ordering::SeqCst),
        4,
        "dropping the inert lease cannot dispose the payload twice"
    );
}

#[test]
fn structurally_valid_library_binding_mismatch_is_rejected_on_load() {
    let mut artifact = editable_artifact();
    let mut changed = false;
    contracts::alter_bindings(&mut artifact, |id| {
        let view = id.clone();
        if view.name() == Some("trim") {
            let segment = view.segments().pop().unwrap();
            *id = id
                .parent()
                .unwrap()
                .child(segment.kind, "replace", segment.occurrence)
                .unwrap();
        }
    });
    for module in &artifact.program.modules {
        changed |= module.native_imports.iter().any(|import| {
            import.binding.name() == Some("replace") && import.signature.params.len() == 1
        });
    }
    assert!(changed);
    let artifact =
        KbcArtifact::from_program(artifact.program, Default::default(), &Default::default())
            .unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let mut runtime = fixture_runtime(Default::default(), Default::default(), Default::default());
    let error = runtime
        .load_program(&program, Default::default())
        .unwrap_err();
    assert!(
        matches!(&error, error
            if error.kind() == RuntimeErrorKind::ModuleValidation
                && error.to_string().contains("native dependency differs from its registered template contract")),
        "{error:?}"
    );
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, 0);
}

#[test]
fn source_free_converted_residual_keeps_its_original_failure_origin() {
    let prepared =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = fixture_runtime(config, Default::default(), Default::default());
    let loaded = runtime.load_program(&prepared, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    let report = runtime
        .execute(&loaded, "converted_error_origin", &[], &Default::default())
        .unwrap();
    let failure = report
        .failure
        .expect("a returned Err is successful execution with a failure preview");
    assert_eq!(failure.message, "42");
    assert_eq!(
        failure
            .trace
            .frames
            .iter()
            .map(|frame| frame.function_name.as_str())
            .collect::<Vec<_>>(),
        ["origin_residual", "converted_error_origin"]
    );
    assert!(
        failure.trace.frames[0]
            .source_uri
            .ends_with("feature-artifact.kgr")
    );
    drop(report.return_value);
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
    runtime.collect_garbage().unwrap();
    replace_with_cold_publication(&mut runtime, &loaded, &prepared);
    assert_eq!(runtime.gc_stats().objects, baseline.objects);
    assert_eq!(
        runtime.gc_stats().root_registrations,
        baseline.root_registrations
    );
}

fn editable_artifact() -> KbcArtifact {
    let artifact = artifact();

    verify_program(&artifact.program, &Default::default()).unwrap();
    artifact
}
