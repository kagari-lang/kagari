#![cfg(feature = "source")]

use crate::{
    BytecodeArtifact,
    declaration_export::ModuleDecl,
    engine::{EngineConfig, KagariEngine},
    program::Program,
    runtime::tests::language::library_namespaces::{check_with_provider, install_provider},
};
use kagari_common::identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata};
use kagari_runtime::module::entry::ProgramEntry;

use rstest::rstest;
use std::{fs, path::PathBuf};

mod provider;

mod rejection;

fn engine() -> KagariEngine {
    let declaration = ModuleDecl::from_source(
        ModuleIdentity {
            package: PackageId("external".into()),
            path: vec!["enums".into()],
        },
        include_str!("../../../../tests/fixtures/language/native_enums/provider.kgr"),
    )
    .unwrap();
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = Some(1);
    install_provider(config, provider::bindings(&declaration))
}

fn artifact(engine: &KagariEngine, body: &str) -> DefinitionMetadata<BytecodeArtifact> {
    let checked = check_with_provider(
        engine,
        &PackageId("external".into()),
        "memory://native-enums.kgr",
        format!("use external::enums;\n{body}"),
    )
    .unwrap();
    engine.emit_artifact(&checked, Default::default()).unwrap()
}

#[rstest]
fn native_registered_enums_execute_from_serialized_artifacts_with_traced_payloads(
    #[base_dir = "tests/fixtures/language/native_enums"]
    #[files("success/*.kgr")]
    path: PathBuf,
) {
    let body = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read fixture {}: {error}", path.display()));
    let compiler = engine();
    let original = artifact(&compiler, &body);
    let decoded =
        BytecodeArtifact::from_bytes(&original.records().to_bytes(original.definitions()).unwrap())
            .unwrap();
    let program =
        Program::from_artifact(decoded, &Default::default(), &Default::default()).unwrap();
    // A fresh Engine loads the executable; it never analyzes the source above.
    let mut runtime = engine().runtime(Default::default());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline = runtime.gc_stats();
    for _ in 0..3 {
        let report = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &Default::default())
            .unwrap();
        assert_eq!(report.return_value.as_i32().unwrap(), 42, "{body}");
        drop(report);
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline.root_registrations
        );
        assert_eq!(runtime.gc_stats().objects, baseline.objects);
    }
}
