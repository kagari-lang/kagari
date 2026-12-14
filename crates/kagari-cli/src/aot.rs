//! Explicit trusted native bundle commands over the SDK deployment API.
#[cfg(feature = "aot")]
use crate::compact::{check_file, entry, export_artifact, runtime_engine, source_session};
use crate::{CliError, args::ScriptBuild};
#[cfg(feature = "aot")]
use kagari::{
    aot::{AotBundle, AotPolicy},
    program::aot::AotBuild,
};
#[cfg(feature = "aot")]
use kagari_base::cancellation::CancellationToken;
use std::path::Path;

#[cfg(feature = "aot")]
pub(super) fn build(source: &Path, output: &Path, script: ScriptBuild) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
    let session = source_session(&cancel)?;
    let checked = check_file(&session, source, &cancel)?;
    let artifact = export_artifact(&session, &checked, script, &cancel)?;
    let missing_entry = || CliError::message(1, "no AOT body for the normal artifact entry");
    let build = AotBuild::prepare(artifact, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?
        .ok_or_else(missing_entry)?;
    if !build.has_normal_entry() {
        return Err(missing_entry());
    }
    build
        .publish(output, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    println!("built native bundle {}", output.display());
    Ok(())
}

#[cfg(feature = "aot")]
pub(super) fn run(directory: &Path) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
    let directory = directory
        .canonicalize()
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let engine = runtime_engine(&cancel)?;
    // SAFETY: `kg run --aot` requires a trusted producer and an authenticated,
    // immutable deployment directory (including its native dependencies).
    let bundle = unsafe { AotBundle::load(&directory, &cancel) }
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let program = bundle
        .link(&engine, AotPolicy::RequireEntry, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    entry::run(&program, true, &cancel)
}

#[cfg(not(feature = "aot"))]
pub(super) fn build(_: &Path, _: &Path, _: ScriptBuild) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg build --aot` requires the aot Cargo feature",
    ))
}

#[cfg(not(feature = "aot"))]
pub(super) fn run(_: &Path) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg run --aot` requires the aot Cargo feature",
    ))
}
