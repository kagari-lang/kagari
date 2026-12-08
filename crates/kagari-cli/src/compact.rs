//! CLI routes for one trusted Compact Core/Std image pair set.

#[cfg(test)]
mod tests;

use crate::{
    CliError, disassembly::read_artifact, output_bindings, print_embedding_error,
    print_source_error, read_source, write_source_artifact,
};
use kagari::engine::source::{
    CheckedModule, SourceSession,
    compact::{self, CompactArtifactOptions},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    artifact::CompactArtifact, verify::VerifiedCompactProgram, wire::MAX_FILE_BYTES,
};
use kagari_runtime::compact::{Engine, Program};
use kagari_stdlib::portable;
use std::path::Path;
#[cfg(feature = "jit")]
use {kagari::program::native::compact::link_entry, kagari_codegen_cranelift::CraneliftBackend};

pub(crate) mod entry;

#[derive(Clone, Copy)]
pub(crate) struct Images<'a> {
    pub(crate) core: (&'a [u8], &'a str),
    pub(crate) standard: (&'a [u8], &'a str),
}

impl Images<'_> {
    pub(crate) fn source_session(
        self,
        cancel: &CancellationToken,
    ) -> Result<(SourceSession, Engine), CliError> {
        compact::staged_standard(self.core, self.standard, output_bindings(), None, cancel)
            .map_err(print_embedding_error)
    }

    pub(crate) fn runtime_engine(self, cancel: &CancellationToken) -> Result<Engine, CliError> {
        portable::compact_installation(self.core, self.standard, Some(output_bindings()), cancel)
            .map(|providers| providers.into_engine())
            .map_err(print_embedding_error)
    }
}

pub(crate) fn build_source(images: Images<'_>, path: &Path, output: &Path) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
    let (engine, _) = images.source_session(&cancel)?;
    let checked = check_file(&engine, path, &cancel)?;
    write_source_artifact(output, &export(&engine, &checked, &cancel)?)
}

pub(crate) fn run_source(images: Images<'_>, path: &Path, jit: bool) -> Result<(), CliError> {
    require_jit_feature(jit)?;
    let cancel = CancellationToken::default();
    let (source, engine) = images.source_session(&cancel)?;
    let checked = check_file(&source, path, &cancel)?;
    run_checked(&source, &engine, &checked, jit, &cancel)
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

fn export_options(cancel: &CancellationToken) -> CompactArtifactOptions {
    let mut options = CompactArtifactOptions::default();
    options.lowering.cancel = cancel.clone();
    options
}

pub(crate) fn export_artifact(
    engine: &SourceSession,
    checked: &CheckedModule,
    cancel: &CancellationToken,
) -> Result<CompactArtifact, CliError> {
    compact::export(checked, export_options(cancel))
        .map_err(|error| print_source_error(engine, error))
}

pub(crate) fn export(
    engine: &SourceSession,
    checked: &CheckedModule,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CliError> {
    export_artifact(engine, checked, cancel)?
        .to_bytes(cancel)
        .map_err(|error| CliError::message(1, error.to_string()))
}

pub(crate) fn run_checked(
    source: &SourceSession,
    engine: &Engine,
    checked: &CheckedModule,
    jit: bool,
    cancel: &CancellationToken,
) -> Result<(), CliError> {
    require_jit_feature(jit)?;
    let program = compact::prepare(checked, &export_options(cancel).lowering)
        .map_err(|error| print_source_error(source, error))?;
    entry::run(&link(engine, program, jit, cancel)?, false, cancel)
}

pub(crate) fn run_artifact(images: Images<'_>, path: &Path, jit: bool) -> Result<(), CliError> {
    require_jit_feature(jit)?;
    let cancel = CancellationToken::default();
    let bytes = read_artifact(path, MAX_FILE_BYTES as u64)?;
    let (program, _) = CompactArtifact::from_bytes(&bytes, &cancel)
        .map_err(|error| CliError::message(1, format!("cannot load Compact artifact: {error}")))?
        .into_parts();
    let engine = images.runtime_engine(&cancel)?;
    entry::run(&link(&engine, program, jit, &cancel)?, false, &cancel)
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
    engine: &Engine,
    program: VerifiedCompactProgram,
    jit: bool,
    cancel: &CancellationToken,
) -> Result<Program, CliError> {
    if jit {
        #[cfg(feature = "jit")]
        {
            let backend = CraneliftBackend::for_host().map_err(|error| {
                CliError::message(1, format!("failed to initialize JIT: {error}"))
            })?;
            return link_entry(engine, program, &backend, cancel).map_err(|error| {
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
