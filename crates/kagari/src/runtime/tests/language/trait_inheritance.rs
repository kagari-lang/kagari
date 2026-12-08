#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use crate::test_support::execution::prepare_source_jit;
use crate::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::{
        KagariEngine,
        source::{CheckedModule, LegacyArtifactOptions},
    },
    error::EmbeddingError,
    program::Compilation,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_runtime::module::entry::ProgramEntry;
use kagari_source::source::SourceFile;
use rstest::rstest;
use std::{fs, path::PathBuf};

mod admission;
mod diagnostics;
mod lifecycle;
mod linking;

fn compile(source: &str) -> Result<BytecodeArtifact, EmbeddingError> {
    standard_engine(Default::default()).compile_to_artifact(
        SourceFile::new("inheritance.kgr", source),
        LegacyArtifactOptions::default(),
    )
}

fn execute(engine: &KagariEngine, checked: &CheckedModule) {
    let artifact = engine.emit_artifact(checked, Default::default()).unwrap();
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        let artifact = if encoded {
            BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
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
        let mut runtime = engine.runtime(context.clone());
        let program = if jit {
            prepare_source_jit(engine, checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        let result = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &program,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        assert_eq!(result.return_value.as_i32().unwrap(), 42);
    }
}

#[rstest]
fn ordinary_execution(
    #[base_dir = "tests/fixtures/language/trait_inheritance/all_routes"]
    #[files("*.kgr")]
    path: PathBuf,
) {
    let source = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read trait inheritance fixture {}: {error}",
            path.display()
        )
    });
    let engine = standard_engine(Default::default());
    let checked = engine
        .compile_source(SourceFile::new("inheritance.kgr", &source))
        .unwrap();
    execute(&engine, &checked);
}

#[rstest]
fn interpreter_execution(
    #[base_dir = "tests/fixtures/language/trait_inheritance/interpreter_routes"]
    #[files("*.kgr")]
    path: PathBuf,
) {
    let source = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read trait inheritance fixture {}: {error}",
            path.display()
        )
    });
    let artifact = compile(&source).unwrap();
    let context = ExecutionContext::default();
    for encoded in [false, true] {
        let artifact = if encoded {
            BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
        } else {
            artifact.clone()
        };
        let mut runtime = standard_engine(Default::default()).runtime(context.clone());
        let program_program =
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let program = runtime
            .load_program(program_program.program(), Default::default())
            .unwrap();
        assert_eq!(
            runtime
                .execute(&program, ProgramEntry::Main, &[], &context)
                .unwrap()
                .return_value
                .as_i32()
                .unwrap(),
            42
        );
    }
}

#[rstest]
fn encoded_execution(
    #[base_dir = "tests/fixtures/language/trait_inheritance/encoded"]
    #[files("*.kgr")]
    path: PathBuf,
) {
    let source = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read trait inheritance fixture {}: {error}",
            path.display()
        )
    });
    let artifact = compile(&source).unwrap();
    let artifact = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = standard_engine(Default::default()).runtime(context.clone());
    let program_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let program = runtime
        .load_program(program_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&program, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[rstest]
fn direct_execution(
    #[base_dir = "tests/fixtures/language/trait_inheritance/direct"]
    #[files("*.kgr")]
    path: PathBuf,
) {
    let source = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read trait inheritance fixture {}: {error}",
            path.display()
        )
    });
    let artifact = compile(&source).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = standard_engine(Default::default()).runtime(context.clone());
    let program_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let program = runtime
        .load_program(program_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&program, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}
