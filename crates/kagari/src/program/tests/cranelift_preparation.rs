use crate::program::native::legacy::NativeCompiler;
use crate::program::tests::source_preparation::standard_engine;

use crate::{
    context::{ExecutionContext, JitPolicy},
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::PreparationOptions,
        source_bindings::{NativeBindings, NativeTarget},
    },
    program::{Compilation, native::legacy::NativePreparationError},
    runtime::Runtime as SdkRuntime,
};
use kagari_base::identity::{ModuleIdentity, PackageId};
use kagari_codegen::{
    BackendConfiguration, BackendFunctionInput, CodegenBackend, diagnostic::BackendCompileError,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{
    abi::native::{NativeCodeOwner, NativeLinkDescription},
    native::NativeCompilationProduct,
};
use kagari_mir::passes::OptLevel;
#[cfg(feature = "native")]
use kagari_runtime::error::RuntimeErrorKind;
use kagari_runtime::execution::{
    JitExecutionStatus, native::PreparedNativeEntry, owned::DriveResult,
};
use kagari_runtime::reload::ReloadValidationError;
use kagari_runtime::{
    RuntimeConfig,
    module::{InstalledProgram, entry::ProgramEntry},
    native::{binding::NativeResult, conversion::context::ConversionContext, typed::NativeContext},
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceLayer,
};
use rstest::rstest;
use std::{
    num::NonZeroUsize,
    sync::{
        Arc, Weak,
        atomic::{AtomicI32, Ordering},
    },
    thread,
};

const PLAYER_SOURCE: &str =
    include_str!("../../../tests/fixtures/embedding/native-shared-players.kgr");

fn player_engine(declaration: &ModuleDecl, value: Arc<AtomicI32>) -> KagariEngine {
    let mut bindings = NativeBindings::new(declaration);
    bindings
        .bind(
            NativeTarget::Function { name: "read" },
            move |_: &mut NativeContext<'_>, (): ()| -> NativeResult<i32> {
                Ok(value.load(Ordering::SeqCst))
            },
        )
        .unwrap();
    let packages = PackageEnvironment::new(
        [(
            declaration.identity().package().clone(),
            PackageScope::default(),
        )]
        .into(),
    )
    .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_source_providers(
            std::slice::from_ref(declaration),
            packages,
            vec![bindings],
            Default::default(),
            &Default::default(),
        )
        .unwrap();
    builder.build().unwrap()
}

/// Observes actual finalized products without changing the backend's output.
struct LifetimeBackend {
    backend: CraneliftBackend,
    pages: Vec<Weak<dyn NativeCodeOwner>>,
}

// SAFETY: every configuration/input/product is delegated unchanged to the real
// Cranelift implementation. Weak page observations grant no execution authority.
unsafe impl CodegenBackend for LifetimeBackend {
    fn configuration(&self) -> BackendConfiguration {
        self.backend.configuration()
    }

    fn compile_function(
        &mut self,
        input: BackendFunctionInput<'_>,
    ) -> Result<NativeCompilationProduct, BackendCompileError> {
        let product = self.backend.compile_function(input)?;
        self.pages.push(Arc::downgrade(&product.owner));
        Ok(product)
    }
}

fn scalar(runtime: &mut SdkRuntime, loaded: &InstalledProgram, entry: &str) -> i32 {
    let report = runtime
        .execute(loaded, entry, &[], &Default::default())
        .unwrap();
    report.return_value.as_i32().expect("scalar player result")
}

#[test]
fn source_mir_uses_real_native_code_after_backend_and_program_drop() {
    let package = PackageId::new("test");
    let declaration = ModuleDecl::from_source(
        ModuleIdentity::new(package.clone(), ["native_player"]).unwrap(),
        include_str!("../../../tests/fixtures/native_player.kgr"),
    )
    .unwrap();
    {
        let first_value = Arc::new(AtomicI32::new(101));
        let second_value = Arc::new(AtomicI32::new(201));
        let first_host = Arc::downgrade(&first_value);
        let engine = player_engine(&declaration, first_value.clone());
        let prepare = |source: &str| {
            let file = engine
                .set_source("native.kgr", source.into(), SourceLayer::Base)
                .unwrap();
            let snapshot = engine.source_snapshot();
            let caller = snapshot
                .file(file)
                .unwrap()
                .module_identity()
                .package()
                .clone();
            let packages = PackageEnvironment::new(
                [
                    (package.clone(), PackageScope::default()),
                    (
                        caller,
                        PackageScope {
                            dependency_aliases: [("test".into(), package.clone())].into(),
                            ..Default::default()
                        },
                    ),
                ]
                .into(),
            )
            .unwrap();
            let checked = engine
                .compile_snapshot(snapshot.with_packages(packages), file, &Default::default())
                .unwrap();
            engine
                .prepare(
                    &checked,
                    PreparationOptions {
                        retain_native_input: true,
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        let program = prepare(PLAYER_SOURCE);
        assert_eq!(PLAYER_SOURCE.matches("40 + 2 % 5").count(), 1);
        let replacement = prepare(&PLAYER_SOURCE.replace("40 + 2 % 5", "43"));
        let candidate = program
            .program()
            .prepare_replacement(replacement.program(), &Default::default())
            .unwrap();
        let mir = Arc::downgrade(program.mir.as_ref().unwrap());
        let context = ExecutionContext {
            jit_policy: JitPolicy::Enabled,
            ..Default::default()
        };
        let mut first = engine.runtime(context.clone());
        let mut second = player_engine(&declaration, second_value.clone()).runtime(context.clone());
        let first_program = first
            .load_program(program.program(), Default::default())
            .unwrap();
        let second_program = second
            .load_program(program.program(), Default::default())
            .unwrap();
        assert!(
            first
                .program(&first_program)
                .unwrap()
                .bytecode()
                .same_version(second.program(&second_program).unwrap().bytecode())
        );
        let worker_program = program.clone();
        let worker_candidate = replacement.clone();
        let (native, next_native, pages) = thread::spawn(move || {
            let mut compiler = NativeCompiler::default();
            let mut backend = LifetimeBackend {
                backend: CraneliftBackend::for_host().unwrap(),
                pages: Vec::new(),
            };
            let native = compiler
                .prepare(
                    &worker_program,
                    ProgramEntry::Main,
                    &mut backend,
                    &Default::default(),
                )
                .unwrap();
            let next = compiler
                .prepare(
                    &worker_candidate,
                    ProgramEntry::Main,
                    &mut backend,
                    &Default::default(),
                )
                .unwrap();
            (native, next, backend.pages)
        })
        .join()
        .unwrap();
        assert_eq!(
            pages.len(),
            2,
            "both bodies must compile through real Cranelift"
        );
        let prepared = (native).install(&mut first, &first_program).unwrap();
        let independent = (native).install(&mut second, &second_program).unwrap();
        first.collect_garbage().unwrap();
        second.collect_garbage().unwrap();
        let first_roots = first.gc_stats().root_registrations;
        let second_roots = second.gc_stats().root_registrations;
        let PreparedNativeEntry::Native(installed) = &prepared else {
            panic!("native first player")
        };
        let PreparedNativeEntry::Native(other) = &independent else {
            panic!("native second player")
        };
        assert_eq!(installed.artifact().code.entry, other.artifact().code.entry);
        drop(program);
        drop(engine);
        for policy in [
            JitPolicy::Enabled,
            JitPolicy::Disabled,
            JitPolicy::Enabled,
            JitPolicy::CompileOnLoad,
            JitPolicy::CompileOnFirstCall,
            JitPolicy::CompileAfterThreshold(10),
        ] {
            let execution = ExecutionContext {
                jit_policy: policy,
                ..Default::default()
            };
            let report = first
                .execute_prepared(
                    &first_program,
                    ProgramEntry::Main,
                    &[],
                    &execution,
                    &prepared,
                )
                .unwrap();
            assert_eq!(report.return_value.as_i32().unwrap(), 42);
            let jit = report.jit.unwrap();
            assert_eq!(jit.backend, installed.artifact().code.backend);
            assert_eq!(jit.function, installed.artifact().function);
            if policy == JitPolicy::Disabled {
                assert_eq!(jit.status, JitExecutionStatus::InterpreterFallback);
                assert!(jit.artifact.is_none());
                assert_eq!(
                    jit.diagnostics,
                    ["JIT disabled by execution context policy"]
                );
            } else {
                assert_eq!(jit.status, JitExecutionStatus::Native);
                assert!(jit.artifact.is_some());
                assert!(jit.diagnostics.is_empty());
            }
            drop(report.return_value);
            first.collect_garbage().unwrap();
            assert_eq!(first.gc_stats().root_registrations, first_roots);
        }
        assert_eq!(scalar(&mut first, &first_program, "script_next"), 1);
        assert_eq!(scalar(&mut first, &first_program, "host_value"), 101);
        assert_eq!(scalar(&mut second, &second_program, "host_value"), 201);
        first
            .replace_program(&first_program, &candidate, Default::default())
            .unwrap();
        let updated = (next_native).install(&mut first, &first_program).unwrap();
        assert_eq!(scalar(&mut first, &first_program, "script_next"), 2);
        assert_eq!(scalar(&mut second, &second_program, "script_next"), 1);
        first_value.store(102, Ordering::SeqCst);
        assert_eq!(scalar(&mut first, &first_program, "host_value"), 102);
        assert_eq!(scalar(&mut second, &second_program, "host_value"), 201);
        let second_before = second.publication_token(&second_program).unwrap();
        assert!(matches!(
            (next_native).install(&mut second, &second_program),
            Err(NativePreparationError::WrongVersion)
        ));
        assert_eq!(
            second.publication_token(&second_program).unwrap(),
            second_before
        );
        for (runtime, loaded, entry, value) in [
            (&mut first, &first_program, &updated, 43),
            (&mut second, &second_program, &independent, 42),
        ] {
            let report = runtime
                .execute_prepared(loaded, ProgramEntry::Main, &[], &context, entry)
                .unwrap();
            assert_eq!(report.return_value.as_i32().unwrap(), value);
            assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
        }
        drop((native, next_native, prepared, updated));
        first.close().unwrap();
        drop(first);
        drop(first_value);
        assert!(
            first_host.upgrade().is_none(),
            "shared code must not retain another player's Rust capture"
        );
        assert!(
            pages[0].upgrade().is_some(),
            "second player still owns the old pages"
        );
        assert!(
            pages[1].upgrade().is_none(),
            "failed delivery must not retain the new pages in player two"
        );
        assert!(
            mir.upgrade().is_none(),
            "installed code and native pages must not retain compiler MIR"
        );
        second_value.store(202, Ordering::SeqCst);
        assert_eq!(scalar(&mut second, &second_program, "host_value"), 202);
        let report = second
            .execute_prepared(
                &second_program,
                ProgramEntry::Main,
                &[],
                &context,
                &independent,
            )
            .unwrap();
        assert_eq!(report.return_value.as_i32().unwrap(), 42);
        assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
        drop(report.return_value);
        second.collect_garbage().unwrap();
        assert_eq!(second.gc_stats().root_registrations, second_roots);
        assert_eq!(second.resources().counters().current_call_depth, 0);
        drop(independent);
        second.close().unwrap();
        drop(second);
        assert!(pages.iter().all(|page| page.upgrade().is_none()));
        assert!(
            mir.upgrade().is_none(),
            "candidate identity must not retain predecessor MIR"
        );
    }
}

fn native_options(level: OptLevel) -> PreparationOptions {
    let mut options = PreparationOptions {
        retain_native_input: true,
        ..Default::default()
    };
    options.lowering.optimization.level = level;
    options
}

fn execute_cranelift_fallback(
    runtime: &mut SdkRuntime,
    program: &Compilation,
    loaded: &InstalledProgram,
    entry: ProgramEntry<'_>,
    diagnostic: &str,
) -> RootedValue {
    let context = runtime.default_context().clone();
    let prepared = NativeCompiler::default()
        .prepare(
            program,
            entry,
            &mut CraneliftBackend::for_host().unwrap(),
            &context.cancellation,
        )
        .and_then(|native_code| native_code.install(runtime, loaded))
        .unwrap();
    let PreparedNativeEntry::Unsupported { diagnostics, .. } = &prepared else {
        panic!("expected Cranelift to decline the body before entry: {prepared:?}");
    };
    assert!(
        diagnostics
            .iter()
            .any(|message| message.contains(diagnostic)),
        "expected {diagnostic:?}, got {diagnostics:?}"
    );

    let report = runtime
        .execute_prepared(loaded, entry, &[], &context, &prepared)
        .unwrap();
    let jit = report.jit.unwrap();
    assert_eq!(jit.status, JitExecutionStatus::InterpreterFallback);
    assert!(jit.artifact.is_none());
    assert_eq!(&jit.diagnostics, diagnostics);
    report.return_value
}

fn assert_scalar_fallback(source: &str, expected: i32, diagnostic: &str, level: OptLevel) {
    let engine = standard_engine();
    let program = engine
        .compile(
            SourceFile::new("fallback.kgr", source),
            native_options(level),
        )
        .unwrap();
    let mut runtime = engine.runtime(ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    });
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;

    let value = execute_cranelift_fallback(
        &mut runtime,
        &program,
        &loaded,
        ProgramEntry::Main,
        diagnostic,
    );
    assert_eq!(value.as_i32().unwrap(), expected);
    drop(value);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, roots);
}

#[rstest]
#[case::ordinary_call("fn helper() -> i32 { 42 } fn main() -> i32 { helper() }", 42)]
#[case::mutable_local("fn main() -> i32 { var value = 40; value += 2; value }", 42)]
#[case::remainder("fn main() -> i32 { 42 % 5 }", 2)]
fn unsupported_mir_selects_interpreter_before_any_script_instruction(
    #[case] source: &str,
    #[case] expected: i32,
) {
    // Keep these operation witnesses unoptimized; Release can fold the remainder.
    assert_scalar_fallback(source, expected, "Cranelift baseline", OptLevel::None);
}

#[rstest]
#[case::multi_block(
    "fn main() -> i32 { var n = 0; while n < 3 { n += 1; } n }",
    3,
    "Cranelift baseline does not support control flow"
)]
#[case::capturing_closure(
    "fn main() -> i32 { var count = 40; val next = || { count = count + 1; count }; next(); next() }",
    42,
    "Cranelift baseline cannot emit precise stack maps for non-scalar slots"
)]
fn unsupported_control_flow_and_references_fall_back_before_entry(
    #[case] source: &str,
    #[case] expected: i32,
    #[case] diagnostic: &str,
    #[values(OptLevel::None, OptLevel::Release)] level: OptLevel,
) {
    assert_scalar_fallback(source, expected, diagnostic, level);
}

#[rstest]
fn async_factory_falls_back_before_entry_and_its_resume_runs_in_the_interpreter(
    #[values(OptLevel::None, OptLevel::Release)] level: OptLevel,
) {
    let engine = standard_engine();
    let source = include_str!("../../../tests/fixtures/authored_future.kgr");
    let program = engine
        .compile(
            SourceFile::new("authored_future.kgr", source),
            native_options(level),
        )
        .unwrap();
    let mir = program.mir.as_ref().unwrap();
    let module = mir
        .modules()
        .iter()
        .find(|module| &module.identity == mir.root())
        .unwrap();
    // ProgramEntry exposes the cold factory, not its private resume body.
    let resume = module
        .functions
        .iter()
        .find(|function| function.name.ends_with("run$resume"))
        .unwrap();
    let links = NativeLinkDescription::scalar();
    let input = BackendFunctionInput::new(module, resume.id, &links).unwrap();
    let error = CraneliftBackend::for_host()
        .unwrap()
        .compile_function(input)
        .unwrap_err();
    assert!(error.is_unsupported());
    assert!(
        error
            .diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.message == "Cranelift cannot execute resume bodies" })
    );

    let context = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    };
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;
    let future = execute_cranelift_fallback(
        &mut runtime,
        &program,
        &loaded,
        ProgramEntry::Export("run"),
        "Cranelift baseline cannot emit precise stack maps for non-scalar slots",
    );
    let owner = runtime
        .start_future(&future, context.runtime_options())
        .unwrap();
    drop(future);
    let DriveResult::Complete(result) = runtime
        .drive(&owner, NonZeroUsize::new(256).unwrap())
        .unwrap()
    else {
        panic!("script-only Future should complete within one slice");
    };
    assert_eq!(result.unwrap().as_i32().unwrap(), 42);
    drop(owner);
    runtime.collect_garbage().unwrap();
    assert_eq!(runtime.gc_stats().root_registrations, roots);
}

#[rstest]
fn real_native_entries_keep_their_values_after_reload_and_collect_at_safepoints(
    #[values(OptLevel::None, OptLevel::Release)] level: OptLevel,
) {
    let engine = standard_engine();
    let prepare = |offset| {
        engine
            .compile(
                SourceFile::new(
                    "versioned.kgr",
                    format!("fn main() -> i32 {{ 40 + {offset} }}"),
                ),
                native_options(level),
            )
            .unwrap()
    };
    let old_program = prepare(2);
    let candidate = prepare(3);
    let context = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    };
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let mut runtime = engine.native_installation().runtime(config);
    runtime.set_default_context(context.clone());
    let old = runtime
        .load_program(old_program.program(), Default::default())
        .unwrap();
    let mut backend = CraneliftBackend::for_host().unwrap();
    let old_native = NativeCompiler::default()
        .prepare(
            &old_program,
            ProgramEntry::Main,
            &mut backend,
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &old))
        .unwrap();
    let PreparedNativeEntry::Native(installed_old) = &old_native else {
        panic!("scalar entry should compile to native code");
    };
    let old_entry = installed_old.artifact().code.entry.clone();
    let independent = runtime
        .load_program(old_program.program(), Default::default())
        .unwrap();
    let independent_native = NativeCompiler::default()
        .prepare(
            &old_program,
            ProgramEntry::Main,
            &mut backend,
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &independent))
        .unwrap();
    let selected_old = runtime.select_program(&old).unwrap();
    let mut outer = runtime
        .begin_execution(&selected_old, context.runtime_options())
        .unwrap();
    let outer_options = outer.runtime().execution_options();
    // The live session's Runtime borrow statically excludes mutable publication.
    // Dynamic admission for forgotten scopes and callbacks is tested at its owner.
    assert_eq!(
        outer.runtime().select_program(&old).unwrap().key(),
        selected_old.key()
    );
    assert_eq!(
        outer.runtime().execution_root().unwrap().key(),
        selected_old.key()
    );
    // Rejected publication must not replace the admitted function's pages.
    let report = outer
        .runtime_mut()
        .execute_prepared_module(
            &selected_old,
            ProgramEntry::Main,
            &old_native,
            outer_options.clone(),
        )
        .unwrap();
    assert_eq!(report.return_value.as_i32().unwrap(), 42);
    assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
    drop(report.return_value);
    drop(outer);
    runtime
        .program(&old)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(candidate.program(), &Default::default()))
        .and_then(|candidate| runtime.replace_program(&old, &candidate, Default::default()))
        .unwrap();
    let current = old.clone();
    let current_native = NativeCompiler::default()
        .prepare(
            &candidate,
            ProgramEntry::Main,
            &mut backend,
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &current))
        .unwrap();
    drop(backend);
    drop(old_program);
    drop(candidate);
    assert_eq!(installed_old.module().key(), selected_old.key());
    assert_eq!(installed_old.artifact().code.entry, old_entry);
    // Retaining code memory is not authority to invoke an obsolete named body.
    // Reject its product even when the host requests interpreter fallback.
    for jit_policy in [JitPolicy::Enabled, JitPolicy::Disabled] {
        let execution = ExecutionContext {
            jit_policy,
            ..Default::default()
        };
        let error = runtime
            .execute_prepared(&old, ProgramEntry::Main, &[], &execution, &old_native)
            .unwrap_err();
        assert!(
            matches!(error, ref error if error.kind() == RuntimeErrorKind::ModuleValidation && error.to_string().contains("different function or execution version"))
        );
    }
    // The independent installation still selects the old product legitimately;
    // the updated installation selects the new one. Both must run actual native code.
    let selected_independent = runtime.select_program(&independent).unwrap();
    let selected_current = runtime.select_program(&current).unwrap();
    for (module, native, value) in [
        (&selected_independent, &independent_native, 42),
        (&selected_current, &current_native, 43),
    ] {
        let mut _session = runtime
            .begin_execution(module, context.runtime_options())
            .unwrap();
        let _session_options = _session.runtime().execution_options();
        _session.runtime_mut().collect_garbage().unwrap();
        let baseline = _session.runtime().gc_stats();
        {
            let mut cx = ConversionContext::new(_session.runtime_mut(), module).unwrap();
            let element = cx.type_for::<i32>().unwrap();
            // The configured minimum does not override live-size growth pacing.
            // A substantial dead buffer makes automatic collection due.
            let values = vec![ValueView::from(9_i32); 65_536];
            let scratch = cx.allocate_array(&element, &values).unwrap();
            assert_eq!(cx.array_len(&scratch).unwrap(), values.len());
        }
        let collections = _session.runtime().gc_stats().completed_cycles;
        // Each actual Native entry offers bounded work. A large installed graph
        // may require several entries to complete one incremental cycle.
        for _ in 0..256 {
            let report = _session
                .runtime_mut()
                .execute_prepared_module(
                    module,
                    ProgramEntry::Main,
                    native,
                    _session_options.clone(),
                )
                .unwrap();
            assert_eq!(report.return_value.as_i32().unwrap(), value);
            assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
            drop(report.return_value);
            if _session.runtime().gc_stats().completed_cycles > collections {
                break;
            }
        }
        assert!(
            _session.runtime().gc_stats().completed_cycles > collections,
            "actual Native entries must advance due collection: {:?}",
            _session.runtime().gc_stats()
        );
        _session.runtime_mut().collect_garbage().unwrap();
        assert_eq!(_session.runtime().gc_stats().objects, baseline.objects);
        assert_eq!(
            _session.runtime().gc_stats().root_registrations,
            baseline.root_registrations
        );
        assert_eq!(
            _session.runtime().resources().counters().current_call_depth,
            0
        );
    }
}
