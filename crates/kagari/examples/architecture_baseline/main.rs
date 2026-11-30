//! O1 architecture baseline; run with the native backend and standard library.
//! `cargo run -p kagari --example architecture_baseline --features stdlib`
//! Timings include the counting allocator's atomic bookkeeping overhead.
#[cfg(feature = "native")]
use kagari::program::native::NativeCompiler;
use kagari_abi::native::NativeLinkDescription;
use kagari_runtime::module::entry::ProgramEntry;

mod memory;

use kagari::{
    context::{ExecutionContext, JitPolicy},
    engine::{KagariEngine, source::ArtifactOptions},
    program::Compilation,
};
use kagari_bytecode::artifact::{ArtifactBuildOptions, KbcArtifact};
use kagari_codegen::{BackendFunctionInput, CodegenBackend};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_common::identity::map::DefinitionContext;
use kagari_compiler::native_input::verify_native_input;
use kagari_contract::native::NativeCompilationProduct;

use kagari_mir::{ids::InstanceId, verify::verify_mir};
use kagari_runtime::execution::JitExecutionStatus;
use kagari_source::source::SourceFile;
use memory::{CountingAllocator, live_bytes};
use std::{hint::black_box, time::Instant};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
const SOURCE: &str = "fn main() -> i32 { 40 + 2 }";

fn sample(mut action: impl FnMut(), label: &str, count: usize) {
    action();
    let mut times = Vec::with_capacity(count);
    for _ in 0..count {
        let start = Instant::now();
        action();
        times.push(start.elapsed().as_nanos());
    }
    times.sort_unstable();
    println!(
        "{label}: median_ns={} min_ns={} max_ns={} samples={count}",
        times[count / 2],
        times[0],
        times[count - 1]
    );
}

fn prepare(bytes: &[u8]) -> Compilation {
    Compilation::from_artifact(
        KbcArtifact::from_bytes(bytes).unwrap(),
        &Default::default(),
        &Default::default(),
    )
    .unwrap()
}

fn context() -> ExecutionContext {
    ExecutionContext::default()
}

fn standard_engine() -> KagariEngine {
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_library(None, &Default::default())
        .unwrap();
    builder.build().unwrap()
}

fn sharing(engine: &KagariEngine, bytes: &[u8], count: usize, shared: bool) {
    let mut runtimes = Vec::with_capacity(count);
    let mut programs = Vec::with_capacity(count);
    let before = live_bytes();
    if shared {
        programs.push(prepare(bytes));
    }
    for _ in 0..count {
        if !shared {
            programs.push(prepare(bytes));
        }
        let program = programs.last().unwrap();
        let mut runtime = engine.runtime(context());
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        runtimes.push((runtime, loaded));
    }
    let bytes = live_bytes() - before;
    let first = runtimes[0].0.select_program(&runtimes[0].1).unwrap();
    for (index, (runtime, loaded)) in runtimes.iter().enumerate() {
        let selected = runtime.select_program(loaded).unwrap();
        assert_eq!(
            selected
                .verified_program()
                .same_version(first.verified_program()),
            shared || index == 0
        );
    }
    println!("retained_rust_heap_bytes={bytes} runtimes={count} shared_preparation={shared}");
    black_box((&programs, &runtimes));
}

fn main() {
    let engine = standard_engine();
    sample(
        || {
            black_box(
                standard_engine()
                    .compile_to_artifact(
                        SourceFile::new("baseline.kgr", SOURCE),
                        Default::default(),
                    )
                    .unwrap(),
            );
        },
        "cold_engine_source_to_artifact",
        21,
    );
    // Obtain the diagnostic (unoptimized) MIR through the same checked provider
    // handoff used for bytecode emission; keep decoding outside the measurements.
    let definitions = DefinitionContext::new().unwrap();
    let diagnostic = engine
        .compile_to_artifact(
            SourceFile::new("baseline.kgr", SOURCE),
            ArtifactOptions {
                lowering: Default::default(),
                ..Default::default()
            },
        )
        .unwrap()
        .import_into(&definitions, &Default::default())
        .unwrap()
        .into_records()
        .into_verified(&Default::default(), &definitions, &Default::default())
        .unwrap();
    let mir_program = verify_native_input(
        &diagnostic.portable_mir().unwrap().bytes,
        diagnostic.bytecode(),
        &Default::default(),
    )
    .unwrap();
    let mir = mir_program
        .modules()
        .iter()
        .find(|module| &module.identity == mir_program.root())
        .unwrap();
    let mut analysis_times = Vec::new();
    for _ in 0..101 {
        let raw = mir.clone().into_unverified();
        let start = Instant::now();
        let verified = verify_mir(raw, &Default::default()).unwrap();
        analysis_times.push(start.elapsed().as_nanos());
        black_box(verified);
    }
    analysis_times.sort_unstable();
    println!(
        "mir_verify_analysis_median_ns={} samples=101 clone_excluded=true",
        analysis_times[50]
    );
    let artifact = engine
        .compile_to_artifact(SourceFile::new("baseline.kgr", SOURCE), Default::default())
        .unwrap();
    let bytes = artifact.records().to_bytes(artifact.definitions()).unwrap();
    let definitions = DefinitionContext::new().unwrap();
    let artifact = artifact
        .import_into(&definitions, &Default::default())
        .unwrap();
    let bytecode_only = KbcArtifact::from_program(
        artifact.records().program.clone(),
        ArtifactBuildOptions::default(),
        &definitions,
        &Default::default(),
    )
    .unwrap()
    .to_bytes(&definitions.snapshot())
    .unwrap();
    println!(
        "artifact_bytes={} bytecode_only_bytes={} portable_mir_payload_bytes={}",
        bytes.len(),
        bytecode_only.len(),
        artifact
            .records()
            .portable_mir
            .as_ref()
            .unwrap()
            .bytes
            .len()
    );
    sample(
        || {
            black_box(prepare(&bytes));
        },
        "decode_and_native_verify",
        101,
    );
    let program = prepare(&bytes);
    sample(
        || {
            let mut runtime = engine.runtime(context());
            black_box(
                runtime
                    .load_program(program.program(), Default::default())
                    .unwrap(),
            );
        },
        "new_runtime_and_shared_program_link",
        101,
    );
    let links = NativeLinkDescription::scalar();
    let input = BackendFunctionInput::new(mir, InstanceId::new(0), &links).unwrap();
    let mut backend = CraneliftBackend::for_host().unwrap();
    // Retain products outside timed calls so page freeing is not compile time.
    let mut products: Vec<NativeCompilationProduct> = Vec::with_capacity(22);
    sample(
        || {
            products.push(backend.compile_function(input).unwrap());
        },
        "native_compile",
        21,
    );
    drop(products);
    let context = context();
    let native_context = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..context.clone()
    };
    let mut runtime = engine.runtime(native_context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    let before_native = live_bytes();
    let native = NativeCompiler::default()
        .prepare(
            &program,
            ProgramEntry::Main,
            &mut backend,
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
        .unwrap();
    let cache_and_install_bytes = live_bytes() - before_native;
    drop(native);
    let cache_bytes = live_bytes() - before_native;
    println!(
        "native_cache_rust_heap_bytes={cache_bytes} cache_plus_install_bytes={cache_and_install_bytes} executable_mappings_excluded=true"
    );
    sample(
        || {
            black_box(
                {
                    let native_code = NativeCompiler::default().prepare(
                        &program,
                        ProgramEntry::Main,
                        &mut backend,
                        &Default::default(),
                    );
                    native_code.and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                }
                .unwrap(),
            );
        },
        "cached_preparation_and_install",
        101,
    );
    let native = NativeCompiler::default()
        .prepare(
            &program,
            ProgramEntry::Main,
            &mut backend,
            &Default::default(),
        )
        .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
        .unwrap();
    for use_native in [false, true] {
        let mut checksum = 0;
        sample(
            || {
                let report = if use_native {
                    runtime
                        .execute_prepared(
                            &loaded,
                            ProgramEntry::Main,
                            &[],
                            &native_context,
                            &native,
                        )
                        .unwrap()
                } else {
                    runtime
                        .execute(&loaded, ProgramEntry::Main, &[], &context)
                        .unwrap()
                };
                if use_native {
                    assert_eq!(report.jit.unwrap().status, JitExecutionStatus::Native);
                }
                assert_eq!(report.return_value.as_i32(), Some(42));
                checksum += 42;
                black_box(report.return_value.as_i32());
            },
            if use_native {
                "sdk_native_call"
            } else {
                "sdk_interpreter_call"
            },
            10_001,
        );
        assert_eq!(checksum, 42 * 10_002);
    }
    for count in [1, 8, 32] {
        sharing(&engine, &bytes, count, true);
        sharing(&engine, &bytes, count, false);
    }
}
