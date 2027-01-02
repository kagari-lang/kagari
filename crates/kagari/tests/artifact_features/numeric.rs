//! Artifact-only entrypoint selected by scripts/check_features.py --numeric-only.
//! Kept outside the workspace test targets so a disposable product is never optional.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::RuntimeLimits;
use kagari_stdlib::portable;
use std::{env, fs};

#[test]
fn source_free_numeric_sampling_executes_and_reclaims_temporary_objects() {
    let path = env::var_os("KAGARI_NUMERIC_ARTIFACT")
        .expect("run scripts/check_features.py --numeric-only to produce the numeric artifact");
    let bytes = fs::read(path).expect("read the freshly emitted numeric artifact");
    let cancel = CancellationToken::default();
    let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(artifact.source_package().is_none());
    let (verified, _) = artifact.into_parts();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let checksum = program.bind::<(), u64>("sampling_checksum").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16 * 1024,
        ..RuntimeLimits::default()
    });
    // Repeated calls on one small heap require reclaiming the geometry objects;
    // the artifact-only SDK does not expose individual GC root registrations.
    for _ in 0..16 {
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(42)
        );
        assert_eq!(
            actor
                .call_with_cancel(checksum.clone(), (), &cancel)
                .unwrap(),
            0x396d503bb05c761a
        );
    }
}
