use kagari_bytecode::{artifact::KbcArtifact, program::verify_program};

mod handles;
mod host_fields;
mod schema;
mod traits;

/// Verify the fixture before editing the executable records.
fn adopt_artifact(artifact: KbcArtifact) -> KbcArtifact {
    verify_program(&artifact.program, &Default::default()).unwrap();
    artifact
}
