use crate::{
    runtime::tests::language::library_namespaces::standard_session, test_support::execution,
};
use kagari_source::source::SourceFile;

#[test]
fn source_free_sum_and_product_call_script_iterators() {
    let engine = standard_session(Default::default());
    let source = include_str!(
        "../../../../../tests/fixtures/language/conversion_traits/foundation-aggregation-calls-script-iterators-synchronously.kgr"
    );
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new("iterator-aggregation.kgr", source),
            Default::default(),
        )
        .unwrap();
    assert!(artifact.source.is_none());
    execution::assert_artifact_returns_i32(&engine, artifact, 42);
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
use crate::test_support::standard::standard_library;

#[test]
fn native_numeric_aggregation_checks_declared_width_and_releases_roots() {
    let engine =
        KagariEngine::with_native_modules(Default::default(), standard_library().modules().unwrap()).unwrap();
    for source in [
        "fn main()->i8 {[127i8,1i8].iter().sum()}",
        "fn main()->u8 {[128u8,2u8].iter().product()}",
        "fn main()->i8 {Vec::from([127i8,1i8]).iter().sum()}",
        "fn main()->u8 {Vec::from([128u8,2u8]).iter().product()}",
        "fn main()->i8 {Vec::from([127i8,1i8]).iter().map(|x| x).sum()}",
        "fn main()->u8 {Vec::from([128u8,2u8]).iter().map(|x| x).product()}",
    ] {
        let artifact = engine
            .compile_to_artifact(SourceFile::new("overflow.kgr", source), Default::default())
            .unwrap();
        let program =
            Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let context = ExecutionContext::default();
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let error = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("integer overflow"),
            "{error:?}"
        );
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}
*/
