use crate::{
    CompileResult,
    engine::{EngineConfig, KagariEngine, source::CheckedModule, source_bindings::NativeBindings},
};
use kagari_common::identity::PackageId;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::SourceLayer,
};
use std::sync::{Mutex, OnceLock};

mod prelude;

/// Prepare a distinct installation for tests that compare providers or definition contexts.
pub(super) fn standard_engine(config: EngineConfig) -> KagariEngine {
    let mut builder = KagariEngine::builder().unwrap();
    builder.config(config);
    builder
        .install_standard_library(None, &Default::default())
        .unwrap();
    builder.build().unwrap()
}

/// Share stateless providers; each test gets fresh source analysis and runtimes.
pub(in crate::runtime::tests) fn standard_session(config: EngineConfig) -> KagariEngine {
    static BASELINE: OnceLock<Mutex<KagariEngine>> = OnceLock::new();
    BASELINE
        .get_or_init(|| Mutex::new(standard_engine(Default::default())))
        .lock()
        .unwrap()
        .new_session(config)
}

/// Install a single authored test provider whose caller needs only the language core.
pub(super) fn install_provider(config: EngineConfig, bindings: NativeBindings<'_>) -> KagariEngine {
    let declaration = bindings.declaration();
    let packages = PackageEnvironment::new(
        [(
            declaration.identity().package().clone(),
            PackageScope::default(),
        )]
        .into(),
    )
    .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder.config(config);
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

/// Check a loose source file with an explicit edge to its authored provider.
pub(super) fn check_with_provider(
    engine: &KagariEngine,
    package: &PackageId,
    name: &str,
    source: impl Into<String>,
) -> CompileResult<CheckedModule> {
    let file = engine.set_source(name, source.into(), SourceLayer::Base)?;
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
                    dependency_aliases: [(package.as_str().to_owned(), package.clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    engine.compile_snapshot(snapshot.with_packages(packages), file, &Default::default())
}

/* Temporarily paused: stdlib restoration (NC01-NC06).
use crate::test_support::standard::standard_library;

#[test]
fn reexports_preserve_trait_type_and_constructor_identity_in_artifacts() {
    let engine =
        KagariEngine::with_native_modules(Default::default(), standard_library().modules().unwrap()).unwrap();
    let source = include_str!(
        "../../../../tests/fixtures/language/library_namespaces/reexports_preserve_trait_type_and_constructor_identity_in_artifacts.kgr"
    );
    let artifact = engine
        .compile_to_artifact(
            SourceFile::new("namespaces.kgr", source),
            Default::default(),
        )
        .unwrap();
    let artifact =
        BytecodeArtifact::from_bytes(&artifact.records().to_bytes(artifact.definitions()).unwrap())
            .unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}
*/
