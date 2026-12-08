#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use crate::test_support::execution::prepare_source_jit;
use crate::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    program::Compilation,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_runtime::module::entry::ProgramEntry;
use kagari_source::source::SourceFile;
use rstest::rstest;
use std::{fs, path::PathBuf};

mod admission;
mod diagnostics;
mod linking;

#[rstest]
fn ordinary_execution(
    #[base_dir = "tests/fixtures/language/generic_associated_types"]
    #[files("*.kgr")]
    path: PathBuf,
) {
    let source = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read generic associated types fixture {}: {error}",
            path.display()
        )
    });
    let engine = standard_engine(Default::default());
    let checked = engine
        .compile_source(SourceFile::new("families.kgr", &source))
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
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
        let loaded_program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        let result = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &loaded_program,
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
