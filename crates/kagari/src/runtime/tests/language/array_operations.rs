#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::runtime::tests::language::library_namespaces::standard_engine;
use crate::test_support::execution::prepare_source_jit;
use crate::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::EngineConfig,
    program::Compilation,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_runtime::module::entry::ProgramEntry;
use kagari_source::source::SourceFile;
use rstest::rstest;

mod rejection;

// Temporarily paused: stdlib restoration (NC01-NC06).
// #[rstest]
// fn ordinary_execution(
//     #[base_dir = "tests/fixtures/language/array_operations"]
//     #[files("ordinary/*.kgr")]
//     path: PathBuf,
// ) {
//     let source = fs::read_to_string(&path)
//         .unwrap_or_else(|error| panic!("failed to read fixture {}: {error}", path.display()));
//     execute(&source);
// }

#[rstest]
#[case::lf(false)]
#[case::crlf(true)]
fn byte_literals_preserve_payloads_fixed_types_and_line_rules(#[case] crlf: bool) {
    let source = include_str!(
        "../../../../tests/fixtures/language/array_operations/line_rules/byte_literals_preserve_payloads_fixed_types_and_line_rules.kgr"
    );
    if crlf {
        execute(&source.replace('\n', "\r\n"));
    } else {
        execute(source);
    }
}

fn execute(source: &str) {
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    let engine = standard_engine(config);
    let checked = engine
        .compile_source(SourceFile::new("array-operations.kgr", source))
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let decoded = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let direct =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let decoded =
        Compilation::from_artifact(decoded, &Default::default(), &Default::default()).unwrap();
    let source_jit = prepare_source_jit(&engine, &checked);
    for (loaded_program, jit) in [(&direct, false), (&decoded, false), (&source_jit, true)] {
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let result = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    loaded_program,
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
        drop(result);
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}
