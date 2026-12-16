//! Inspect the offline producer on a verified, optionally stripped scalar KBC.
#[cfg(all(test, target_pointer_width = "64"))]
mod tests;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{CallPolicy, project_image},
};
use kagari_codegen_llvm::{Unsupported, emit_ir};
use std::{env, fs};

fn main() -> Result<(), String> {
    let input = env::args_os().nth(1).ok_or("expected a scalar KBC file")?;
    let cancel = CancellationToken::default();
    let bytes = fs::read(input).map_err(|error| error.to_string())?;
    let artifact =
        CompactArtifact::from_bytes(&bytes, &cancel).map_err(|error| error.to_string())?;
    print!("{}", module(&artifact, &cancel)?);
    Ok(())
}

fn module(artifact: &CompactArtifact, cancel: &CancellationToken) -> Result<String, String> {
    let bodies = project_image(artifact.program(), CallPolicy::Canonical, cancel)
        .map_err(|error| error.to_string())?;
    if bodies.iter().all(Option::is_none) {
        return Err("no native projection".into());
    }
    emit_ir(&bodies, Unsupported::Reject, cancel)
        .map(|module| module.ir)
        .map_err(|e| format!("{e:?}"))
}
