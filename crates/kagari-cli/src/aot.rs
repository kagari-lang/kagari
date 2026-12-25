//! Explicit trusted native bundle commands over the SDK deployment API.
use crate::{
    CliError,
    args::{AotProducer, OutputOptions, ScriptBuild},
};
#[cfg(feature = "aot")]
use crate::{
    compact::{check_file, entry, export_artifact, runtime_engine, source_session},
    embedding_error,
    progress::{Operation, Request},
    report::{Report, product::Product},
};
#[cfg(feature = "aot")]
use kagari::{
    aot::{AotBundle, AotPolicy},
    engine::source::driver::Driver,
    program::aot::{AotBackend, AotBuild},
};
#[cfg(feature = "aot")]
use kagari_base::cancellation::CancellationToken;
use std::{num::NonZeroUsize, path::Path};

#[cfg(feature = "aot")]
pub(super) fn build(
    source: &Path,
    output: &Path,
    backend: AotProducer,
    script: ScriptBuild,
    jobs: NonZeroUsize,
    options: OutputOptions,
) -> Result<(), CliError> {
    let request = Request::new(Operation::Build(script), options);
    let context = source.display().to_string();
    request.plan(1);
    let unit = request.unit(0, &context);
    let mut report = Report::new("build");
    let result = publish(
        source,
        output,
        backend,
        script,
        unit.driver().with_jobs(jobs),
        jobs,
        &request.cancel,
    );
    unit.finish(result.is_ok());
    if result.is_ok() {
        report
            .products
            .push(Product::standalone(&context, "aot", output));
    }
    report.built(&context, result);
    report.complete(&request)
}

#[cfg(feature = "aot")]
fn publish(
    source: &Path,
    output: &Path,
    backend: AotProducer,
    script: ScriptBuild,
    driver: Driver<'_>,
    jobs: NonZeroUsize,
    cancel: &CancellationToken,
) -> Result<(), CliError> {
    let session = source_session(cancel)?;
    let checked = check_file(driver, &session, source, cancel)?;
    checked.require_entry().map_err(embedding_error)?;
    let artifact = export_artifact(driver, &checked, script, cancel)?;
    drop(checked);
    drop(session);
    let missing_entry = || CliError::message(1, "no AOT body for the normal artifact entry");
    let backend = match backend {
        AotProducer::Cranelift => AotBackend::Cranelift { jobs },
        AotProducer::Llvm => AotBackend::Llvm,
    };
    let build = AotBuild::prepare(artifact, backend, cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?
        .ok_or_else(missing_entry)?;
    if !build.has_normal_entry() {
        return Err(missing_entry());
    }
    build
        .publish(output, cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    Ok(())
}

#[cfg(feature = "aot")]
pub(super) fn run(directory: &Path, options: OutputOptions) -> Result<i32, CliError> {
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
    entry::announce(&directory, options)?;
    entry::run(&program, true, &cancel)
}

#[cfg(not(feature = "aot"))]
pub(super) fn build(
    _: &Path,
    _: &Path,
    _: AotProducer,
    _: ScriptBuild,
    _: NonZeroUsize,
    _: OutputOptions,
) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg build --aot` requires the aot Cargo feature",
    ))
}

#[cfg(not(feature = "aot"))]
pub(super) fn run(_: &Path, _: OutputOptions) -> Result<i32, CliError> {
    Err(CliError::message(
        2,
        "`kg run --aot` requires the aot Cargo feature",
    ))
}
