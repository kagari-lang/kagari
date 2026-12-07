use crate::{
    BytecodeArtifact, context::ExecutionContext, program::Program,
    runtime::tests::language::library_namespaces::standard_session,
};
use kagari_runtime::module::entry::ProgramEntry;
use kagari_source::source::SourceFile;

mod admission;
mod rejection;
mod resources;

#[test]
fn iterator_only_terminals_and_boxed_iter_execute_without_source() {
    let engine = standard_session(Default::default());
    let source = include_str!(
        "../../../../tests/fixtures/language/iteration_traits/iterator_only_terminals.kgr"
    );
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new("iterator-only-terminals.kgr", source),
            Default::default(),
        )
        .unwrap();
    let artifact = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    assert!(artifact.source.is_none());
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let roots = runtime.gc_stats().root_registrations;

    let result = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    assert_eq!(result.return_value.as_i32().unwrap(), 42);
    drop(result);

    // Both returned tuples remain rooted during their respective counts. An extra
    // live object in the iterated pair means iter() reboxed the cursor.
    let objects = ["copied_pair", "iterated_pair"].map(|entry| {
        let pair = runtime.execute(&loaded, entry, &[], &context).unwrap();
        runtime.collect_garbage().unwrap();
        let objects = runtime.gc_stats().objects;
        drop(pair);
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots, "{entry}");
        objects
    });
    assert_eq!(objects[0], objects[1], "iter() must reuse the boxed cursor");
}

// Temporarily paused: stdlib restoration (NC01-NC06).
// use crate::test_support::standard::standard_library;
//
// #[rstest]
// fn ordinary_execution(
//     #[base_dir = "tests/fixtures/language/iteration_traits"]
//     #[files("ordinary/*.kgr")]
//     path: PathBuf,
// ) {
//     let source = fs::read_to_string(&path)
//         .unwrap_or_else(|error| panic!("failed to read fixture {}: {error}", path.display()));
//     let mut config = EngineConfig::default();
//     config.default_runtime.gc.collection_threshold = Some(1);
//     let engine = KagariEngine::with_native_modules(config, standard_library().modules().unwrap()).unwrap();
//     let artifact = engine
//         .compile_to_artifact(
//             SourceFile::new("standard-traits.kgr", &source),
//             Default::default(),
//         )
//         .unwrap();
//     for (encoded, jit) in [(false, false), (true, false), (true, true)] {
//         let artifact = if encoded {
//             BytecodeArtifact::from_bytes(
//                 &artifact.to_bytes().unwrap(),
//             )
//             .unwrap()
//         } else {
//             artifact.clone()
//         };
//         let context = ExecutionContext {
//             jit_policy: if jit {
//                 JitPolicy::Enabled
//             } else {
//                 JitPolicy::Disabled
//             },
//             ..Default::default()
//         };
//         let mut runtime = engine.runtime(context.clone());
//         let loaded_program =
//             Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
//         let loaded = runtime
//             .load_program(loaded_program.program(), Default::default())
//             .unwrap();
//         runtime.collect_garbage().unwrap();
//         let roots = runtime.gc_stats().root_registrations;
//         let result = if jit {
//             let mut backend = CraneliftBackend::for_host().unwrap();
//             let prepared = NativeCompiler::default()
//                 .prepare(
//                     &loaded_program,
//                     ProgramEntry::Main,
//                     &mut backend,
//                     &context.cancellation,
//                 )
//                 .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
//                 .unwrap();
//             runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
//         } else {
//             runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
//         }
//         .unwrap();
//         assert_eq!(result.return_value.as_i32().unwrap(), 42);
//         drop(result);
//         runtime.collect_garbage().unwrap();
//         assert_eq!(runtime.gc_stats().root_registrations, roots);
//     }
// }
