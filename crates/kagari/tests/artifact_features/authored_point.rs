//! Standalone consumer: a stripped Compact artifact is the only program input.
use kagari::engine::core_engine;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::artifact::CompactArtifact;
use std::{env, fs};

#[test]
fn authored_point_compares_without_optional_providers() {
    let cancel = CancellationToken::default();
    let path = env::var_os("KAGARI_POINT_ARTIFACT").expect("run check_features.py --core-only");
    let artifact = CompactArtifact::from_bytes(&fs::read(path).unwrap(), &cancel).unwrap();
    assert!(artifact.source_package().is_none());
    let (verified, _) = artifact.into_parts();
    let engine = core_engine(&cancel).unwrap();
    let program = engine.link(verified, &cancel).unwrap();
    let result = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    // main requires same(x, different label) and !same(different x, same label).
    assert_eq!(result.scalar::<bool>(), Some(true));
}
