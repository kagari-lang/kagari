//! The same portable artifact is consumed with source, native, or neither feature.
#[path = "support/standard.rs"]
mod standard;
#[cfg(feature = "source")]
use standard::standard_library;

#[cfg(not(feature = "source"))]
fn standard_library() -> &'static kagari_stdlib::StandardLibrary {
    static LIBRARY: std::sync::LazyLock<kagari_stdlib::StandardLibrary> =
        std::sync::LazyLock::new(|| standard::from_fixture("feature_artifact.kbc"));
    &LIBRARY
}

#[cfg(feature = "native")]
use kagari::context::JitPolicy;
#[cfg(feature = "native")]
use kagari::program::CompilationPreparationError;
#[cfg(feature = "native")]
use kagari::program::native::NativeCompiler;
use kagari::{
    context::ExecutionContext,
    engine::{EngineConfig, KagariEngine},
    program::{Compilation, Program},
    runtime::Runtime,
};
use kagari_bytecode::{
    artifact::{ArtifactBuildOptions, KbcArtifact},
    native_input::PortableMir,
    program::{identity, verify_program},
};
use kagari_common::identity::{map::DefinitionContext, metadata::DefinitionMetadata};
use kagari_runtime::{
    error::RuntimeErrorKind,
    module::{InstalledProgram, entry::ProgramEntry},
    native::{conversion::context::ConversionContext, objects::Object},
    reload::ReloadValidationError,
};
use kagari_types::ty::Ty;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[cfg(feature = "source")]
use kagari_source::source::SourceFile;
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

fn engine(config: EngineConfig, drops: Arc<AtomicUsize>) -> KagariEngine {
    {
        let mut builder = KagariEngine::builder().unwrap();
        builder
            .install_all(standard_library().modules().unwrap())
            .unwrap();
        builder.config(config);
        builder
            .install(provider::module(builder.declarations(), drops))
            .unwrap();
        builder.install(native_enums::module().unwrap()).unwrap();
        builder
            .install(try_carrier::module(standard_library().declarations()).unwrap())
            .unwrap();
        builder.build().unwrap()
    }
}

fn artifact_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let path = workspace.join("target/fixtures/feature_artifact.kbc");
        #[cfg(feature = "source")]
        {
            let source = SourceFile::new(
                "memory://feature-artifact.kgr",
                include_str!("fixtures/feature_artifact.kgr"),
            );
            let artifact = engine(Default::default(), Default::default())
                .compile_to_artifact(source, Default::default())
                .unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                &path,
                artifact.records().to_bytes(artifact.definitions()).unwrap(),
            )
            .unwrap();
        }
        fs::read(path).expect("generate the target fixture with regenerate_feature_artifact")
    })
}

fn artifact() -> DefinitionMetadata<KbcArtifact> {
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
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = engine(config, Default::default()).runtime(context.clone());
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
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = engine(config, Default::default()).runtime(context.clone());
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
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let mut runtime = engine(config, Default::default()).runtime(context.clone());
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
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let mut runtime = engine(config, Default::default()).runtime(Default::default());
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
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let mut runtime = engine(config, Default::default()).runtime(Default::default());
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
    let (context, artifact) = editable_artifact();
    let definitions = context.snapshot();
    for corrupt in 0..3 {
        let mut program = artifact.program.clone();
        let import = program
            .modules
            .iter_mut()
            .flat_map(|module| &mut module.native_imports)
            .find(|import| match corrupt {
                0 => !import.signature.params.is_empty(),
                1 => definitions
                    .resolve(import.binding)
                    .unwrap()
                    .last()
                    .is_some_and(|part| part.name == "apply"),
                _ => {
                    matches!(import.signature.params.first(), Some(Ty::Array(_)))
                        && matches!(import.signature.result, Ty::NativeObject(_))
                }
            })
            .unwrap();
        match corrupt {
            0 => import.signature.params.clear(),
            1 => {
                let Ty::NativeObject(nominal) = &import.signature.params[0] else {
                    panic!("application payload receiver")
                };
                import.signature.params[0] = Ty::Array(Box::new(nominal.arguments[0].clone()));
            }
            _ => import.signature.params[0] = import.signature.result.clone(),
        }
        assert!(
            KbcArtifact::from_program(program, Default::default(), &context, &Default::default())
                .is_err(),
            "forgery {corrupt}"
        );
    }
}

#[test]
fn native_payload_interpretation_follows_the_feature_boundary() {
    let (context, valid) = editable_artifact();
    let malformed = KbcArtifact::from_program(
        valid.program,
        ArtifactBuildOptions {
            portable_mir: Some(PortableMir { bytes: vec![0xff] }),
            ..Default::default()
        },
        &context,
        &Default::default(),
    )
    .unwrap();
    // The envelope is valid in both builds; only native-enabled preparation reads MIR.
    malformed
        .validate_for_loader(&Default::default(), &context, &Default::default())
        .unwrap();
    let malformed =
        DefinitionMetadata::checked(context.snapshot(), malformed, &Default::default()).unwrap();
    let result = Compilation::from_artifact(malformed, &Default::default(), &Default::default());
    #[cfg(feature = "native")]
    assert!(matches!(
        result,
        Err(CompilationPreparationError::NativeInput(_))
    ));
    #[cfg(not(feature = "native"))]
    {
        let program = result.unwrap();
        let context = ExecutionContext::default();
        let mut runtime = engine(Default::default(), Default::default()).runtime(context.clone());
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        assert_eq!(
            runtime
                .execute(&loaded, ProgramEntry::Main, &[], &context)
                .unwrap()
                .return_value
                .as_i32(),
            Some(42)
        );
    }
}

#[cfg(feature = "source")]
#[test]
fn portable_fixture_matches_source_emission() {
    let source = SourceFile::new(
        "memory://feature-artifact.kgr",
        include_str!("fixtures/feature_artifact.kgr"),
    );
    let generated = engine(Default::default(), Default::default())
        .compile_to_artifact(source, Default::default())
        .unwrap();
    assert_eq!(
        generated
            .records()
            .to_bytes(generated.definitions())
            .unwrap(),
        artifact_bytes()
    );
}

#[cfg(feature = "native")]
mod native {
    use super::*;
    use kagari_codegen::{
        BackendConfiguration, BackendFunctionInput, CodegenBackend, diagnostic::BackendCompileError,
    };
    use kagari_mir::instruction::{Constant, Instruction, Terminator};
    use kagari_runtime::execution::JitExecutionStatus;
    use kagari_runtime::jit_abi::jit_poll_execution;
    use std::sync::Arc;
    use {
        kagari_abi::{
            native::{BackendId, BackendTarget, ExecutableEntryPoint, NativeCodeOwner},
            native_call::{JIT_STATUS_OK, JitValue, NativeInvocationContext},
        },
        kagari_contract::{
            ids::FunctionRef,
            native::{ExecutableFunctionArtifact, NativeCompilationProduct},
        },
    };

    #[derive(Debug)]
    struct StaticCode;

    impl NativeCodeOwner for StaticCode {}

    struct Backend;

    unsafe extern "C" fn forty_two(
        runtime: *const NativeInvocationContext,
        result: *mut JitValue,
    ) -> i32 {
        for offset in 0..2 {
            let status =
                unsafe { jit_poll_execution((*runtime).runtime.cast_mut().cast(), offset) };
            if status != JIT_STATUS_OK {
                return status;
            }
        }
        unsafe {
            result.write(JitValue::i32(42));
        }
        JIT_STATUS_OK
    }

    // SAFETY: only the exact two-point constant function is accepted; the process-
    // lifetime C-ABI fixture preserves its charges and result without heap access.
    unsafe impl CodegenBackend for Backend {
        fn configuration(&self) -> BackendConfiguration {
            BackendConfiguration {
                backend: BackendId::new("artifact-fixture"),
                target: BackendTarget::new("host-fixture", usize::BITS as u8),
                options: vec![],
            }
        }

        fn compile_function(
            &mut self,
            input: BackendFunctionInput<'_>,
        ) -> Result<NativeCompilationProduct, BackendCompileError> {
            assert!(input.function().params.is_empty());
            assert_eq!(input.function().blocks.len(), 1);
            let block = &input.function().blocks[0];
            let [
                Instruction::LoadConst {
                    dst,
                    constant: Constant::I32(42),
                },
            ] = block.instructions.as_slice()
            else {
                panic!("constant fixture");
            };
            assert!(
                matches!(block.terminator, Some(Terminator::Return(Some(value))) if value == *dst)
            );
            let config = self.configuration();
            let mut artifact = ExecutableFunctionArtifact::new(
                config.backend,
                config.target,
                FunctionRef::new(input.function_ref().index()),
            );
            artifact.code.entry = ExecutableEntryPoint::Native {
                symbol: "forty_two".into(),
                address: forty_two as *const () as usize,
            };
            Ok(NativeCompilationProduct {
                artifact,
                owner: Arc::new(StaticCode),
            })
        }
    }

    #[test]
    fn native_artifact_preparation_and_execution_need_no_frontend() {
        let program =
            Compilation::from_artifact(artifact(), &Default::default(), &Default::default())
                .unwrap();
        assert!(program.has_native_input());
        let context = ExecutionContext {
            jit_policy: JitPolicy::Enabled,
            ..Default::default()
        };
        let mut runtime = engine(Default::default(), Default::default()).runtime(context.clone());
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        let prepared = NativeCompiler::default()
            .prepare(
                &program,
                ProgramEntry::Main,
                &mut Backend,
                &Default::default(),
            )
            .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
            .unwrap();
        let report = runtime
            .execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
            .unwrap();
        assert_eq!(report.return_value.as_i32(), Some(42));
        assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
    }
}

#[cfg(feature = "native")]
#[test]
fn real_cranelift_compiles_portable_artifact_without_source() {
    use kagari_codegen_cranelift::CraneliftBackend;
    use kagari_runtime::execution::{JitExecutionStatus, native::PreparedNativeEntry};
    let program =
        Compilation::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    };

    let mut runtime = engine(Default::default(), Default::default()).runtime(context.clone());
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
    assert!(matches!(prepared, PreparedNativeEntry::Native(_)));
    let report = runtime
        .execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        .unwrap();
    assert_eq!(report.return_value.as_i32(), Some(42));
    assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
    let prepared = NativeCompiler::default()
        .prepare(
            &program,
            "required_methods",
            &mut CraneliftBackend::for_host().unwrap(),
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
        .unwrap();
    assert!(matches!(prepared, PreparedNativeEntry::Unsupported { .. }));
    let report = runtime
        .execute_prepared(&loaded, "required_methods", &[], &context, &prepared)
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
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = engine(config, drops.clone()).runtime(context.clone());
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
    let mut other = engine(Default::default(), drops.clone()).runtime(context);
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
    let (context, mut artifact) = editable_artifact();
    let definitions = context.snapshot();
    let mut changed = false;
    contracts::alter_bindings(&mut artifact, &context, |id| {
        let view = definitions.resolve(*id).unwrap();
        if view.last().is_some_and(|part| part.name == "trim") {
            let segment = view.last().unwrap();
            *id = context
                .intern_child(
                    definitions.parent(*id).unwrap().unwrap(),
                    segment.kind,
                    "replace",
                    segment.occurrence,
                )
                .unwrap();
        }
    });
    let definitions = context.snapshot();
    for module in &artifact.program.modules {
        changed |= module.native_imports.iter().any(|import| {
            definitions
                .resolve(import.binding)
                .unwrap()
                .last()
                .is_some_and(|part| part.name == "replace")
                && import.signature.params.len() == 1
        });
    }
    assert!(changed);
    let artifact = KbcArtifact::from_program(
        artifact.program,
        Default::default(),
        &context,
        &Default::default(),
    )
    .unwrap();
    let artifact =
        DefinitionMetadata::checked(context.snapshot(), artifact, &Default::default()).unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let mut runtime = engine(Default::default(), Default::default()).runtime(Default::default());
    let error = runtime
        .load_program(&program, Default::default())
        .unwrap_err();
    assert!(
        matches!(&error, error
            if error.kind() == RuntimeErrorKind::ModuleValidation
                && error.to_string().contains("native binding differs from its registered contract")),
        "{error:?}"
    );
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, 0);
}

#[test]
fn source_free_converted_residual_keeps_its_original_failure_origin() {
    let prepared =
        Program::from_artifact(artifact(), &Default::default(), &Default::default()).unwrap();
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let mut runtime = engine(config, Default::default()).runtime(Default::default());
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

fn editable_artifact() -> (DefinitionContext, KbcArtifact) {
    let context = DefinitionContext::new().unwrap();
    let artifact = artifact()
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    let table = identity::collect(
        &artifact.program.modules.iter().collect::<Vec<_>>(),
        &context,
        &Default::default(),
    )
    .unwrap();
    verify_program(&artifact.program, &table, &Default::default()).unwrap();
    (context, artifact)
}
