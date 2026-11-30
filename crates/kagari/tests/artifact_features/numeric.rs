//! Artifact-only entrypoint selected by scripts/check_features.py --numeric-only.
//! Kept outside the workspace test targets so a disposable product is never optional.
use kagari::{BytecodeArtifact, context::ExecutionContext, program::Program};
use kagari_runtime::{RuntimeConfig, module::entry::ProgramEntry};
use kagari_stdlib::portable;
use std::{env, fs};

#[test]
fn source_free_numeric_sampling_executes_and_releases_roots() {
    let path = env::var_os("KAGARI_NUMERIC_ARTIFACT")
        .expect("run scripts/check_features.py --numeric-only to produce the numeric artifact");
    let bytes = fs::read(path).expect("read the freshly emitted numeric artifact");
    let artifact = BytecodeArtifact::from_bytes(&bytes).unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    assert!(program.bytecode().source_package().is_none());
    let mut config = RuntimeConfig::default();
    config.gc.collection_threshold = Some(1);
    let context = ExecutionContext::default();
    let mut runtime = portable::installation(None, &context.cancellation)
        .unwrap()
        .runtime(config);
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    runtime.collect_garbage().unwrap();
    let baseline_roots = runtime.gc_stats().root_registrations;
    // main and the exported checksum both include exact PRNG and tolerant geometry checks.
    for entry in [
        ProgramEntry::Main,
        ProgramEntry::Export("sampling_checksum"),
    ] {
        let result = runtime.execute(&loaded, entry, &[], &context).unwrap();
        match entry {
            ProgramEntry::Main => assert_eq!(result.return_value.as_i32(), Some(42)),
            _ => assert_eq!(result.return_value.as_u64(), Some(0x396d503bb05c761a)),
        }
        drop(result);
        runtime.collect_garbage().unwrap();
        assert_eq!(
            runtime.gc_stats().root_registrations,
            baseline_roots,
            "{entry:?}"
        );
        assert_eq!(
            runtime.resources().counters().current_call_depth,
            0,
            "{entry:?}"
        );
        assert!(!runtime.is_quarantined(), "{entry:?}");
    }
}
