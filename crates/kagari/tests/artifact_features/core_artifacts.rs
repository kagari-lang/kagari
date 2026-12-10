//! Standalone consumer: a stripped Compact artifact is the only program input.
use kagari::engine::core_engine;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use std::{env, fs};

fn run_core_fixture(artifact_env: &str) -> Option<bool> {
    let cancel = CancellationToken::default();
    let path = env::var_os(artifact_env).expect("run check_features.py --core-only");
    let artifact = CompactArtifact::from_bytes(&fs::read(path).unwrap(), &cancel).unwrap();
    assert!(artifact.source_package().is_none());
    let (verified, _) = artifact.into_parts();
    let engine = core_engine(&cancel).unwrap();
    let program = engine.link(verified, &cancel).unwrap();
    let result = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    result.scalar::<bool>()
}

#[test]
fn authored_point_compares_without_optional_providers() {
    assert_eq!(run_core_fixture("KAGARI_POINT_ARTIFACT"), Some(true));
}

#[test]
fn string_expansion_works_without_source_or_stdlib() {
    assert_eq!(run_core_fixture("KAGARI_CORE_STRING_ARTIFACT"), Some(true));
}

#[test]
fn integer_powers_run_without_source_or_stdlib() {
    assert_eq!(run_core_fixture("KAGARI_CORE_POWERS_ARTIFACT"), Some(true));
}
