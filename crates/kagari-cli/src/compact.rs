//! Source and artifact execution through the bundled providers.

pub(crate) mod input;
#[cfg(test)]
mod tests;

use self::input::Artifacts;
use crate::{
    CliError, args::ScriptBuild, output_bindings, print_embedding_error, print_source_error,
    read_source, write_source_artifact,
};
#[cfg(feature = "jit")]
use kagari::engine::with_jit;
use kagari::{
    engine::source::{self, ArtifactOptions, CheckedModule, SourceSession},
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact},
    verify::VerifiedCompactProgram,
};
use kagari_runtime::compact::{Engine, Program};
use kagari_stdlib::portable;
use std::path::{Path, PathBuf};

pub(crate) mod entry;

pub(crate) fn source_session(cancel: &CancellationToken) -> Result<SourceSession, CliError> {
    SourceSession::standard(None, cancel).map_err(print_embedding_error)
}

pub(crate) fn runtime_engine(cancel: &CancellationToken) -> Result<Engine, CliError> {
    portable::installation(
        portable::InstallationOptions {
            output: Some(output_bindings()),
            ..Default::default()
        },
        cancel,
    )
    .map(|providers| providers.into_engine())
    .map_err(|error| print_embedding_error(EmbeddingError::Registration { error }))
}

pub(crate) fn build_source(
    path: &Path,
    output: &Path,
    kind: ArtifactKind,
    script: ScriptBuild,
) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
    let source = source_session(&cancel)?;
    let checked = check_file(&source, path, &cancel)?;
    let artifact = export_artifact(&source, &checked, script, &cancel)?;
    let bytes = match kind {
        ArtifactKind::Package => artifact.to_bytes(&cancel),
        ArtifactKind::Application => artifact.to_application_bytes(&cancel),
    }
    .map_err(|error| CliError::message(1, error.to_string()))?;
    write_source_artifact(output, &bytes)
}

pub(crate) fn run_source(path: &Path, script: ScriptBuild, jit: bool) -> Result<(), CliError> {
    require_jit_feature(jit)?;
    let cancel = CancellationToken::default();
    let source = source_session(&cancel)?;
    let checked = check_file(&source, path, &cancel)?;
    run_checked(&source, &checked, script, jit, &cancel)
}

pub(crate) fn check_file(
    engine: &SourceSession,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<CheckedModule, CliError> {
    engine
        .analyze_source(read_source(path)?, cancel)
        .and_then(|analysis| analysis.check(cancel))
        .map_err(|error| print_source_error(engine, error))
}

fn export_options(script: ScriptBuild, cancel: &CancellationToken) -> ArtifactOptions {
    let mut options = if script.release {
        ArtifactOptions::release()
    } else {
        ArtifactOptions::default()
    };
    if let Some(enabled) = script.overflow_checks {
        options = options.with_overflow_checks(enabled);
    }
    options.lowering.cancel = cancel.clone();
    options
}

pub(crate) fn export_artifact(
    engine: &SourceSession,
    checked: &CheckedModule,
    script: ScriptBuild,
    cancel: &CancellationToken,
) -> Result<CompactArtifact, CliError> {
    source::export(checked, export_options(script, cancel))
        .map_err(|error| print_source_error(engine, error))
}

pub(crate) fn run_checked(
    source: &SourceSession,
    checked: &CheckedModule,
    script: ScriptBuild,
    jit: bool,
    cancel: &CancellationToken,
) -> Result<(), CliError> {
    require_jit_feature(jit)?;
    let program = source::prepare(checked, &export_options(script, cancel).lowering)
        .map_err(|error| print_source_error(source, error))?;
    let engine = runtime_engine(cancel)?;
    entry::run(&link(engine, program, jit, cancel)?, false, cancel)
}

pub(crate) fn run_artifact(
    path: &Path,
    dependencies: &[PathBuf],
    jit: bool,
) -> Result<(), CliError> {
    require_jit_feature(jit)?;
    let cancel = CancellationToken::default();
    let input = Artifacts::read(path, dependencies)?;
    let (program, _) =
        CompactArtifact::from_bytes_with_dependencies(&input.root, &input.dependencies(), &cancel)
            .map_err(|error| input.diagnostic("load", error))?
            .into_parts();
    drop(input);
    let engine = runtime_engine(&cancel)?;
    entry::run(&link(engine, program, jit, &cancel)?, false, &cancel)
}

pub(crate) fn require_jit_feature(jit: bool) -> Result<(), CliError> {
    if jit && !cfg!(feature = "jit") {
        return Err(CliError::message(
            2,
            "this kagari binary was built without the `jit` feature",
        ));
    }
    Ok(())
}

fn link(
    engine: Engine,
    program: VerifiedCompactProgram,
    jit: bool,
    cancel: &CancellationToken,
) -> Result<Program, CliError> {
    if jit {
        #[cfg(feature = "jit")]
        {
            let engine = with_jit(engine).map_err(|error| {
                CliError::message(1, format!("failed to initialize JIT: {error}"))
            })?;
            return engine
                .require_jit_entry()
                .link(program, cancel)
                .map_err(|error| {
                    CliError::message(1, format!("native preparation failed: {error}"))
                });
        }
        #[cfg(not(feature = "jit"))]
        require_jit_feature(jit)?;
    }
    engine
        .link(program, cancel)
        .map_err(|error| CliError::message(1, format!("Compact link failed: {error}")))
}
