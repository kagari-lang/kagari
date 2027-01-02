//! Source and artifact execution through the bundled providers.

pub(crate) mod input;
#[cfg(test)]
mod tests;

use self::input::Artifacts;
use crate::{
    CliError,
    args::{JitMode, OutputOptions, ScriptBuild},
    embedding_error, output_bindings,
    progress::{Request, write_error},
    report::Report,
};
#[cfg(feature = "jit")]
use kagari::{JitMode as RuntimeJitMode, engine::with_jit};
use kagari::{
    engine::source::{
        CheckedModule, SourceSession, driver::Driver, observer::CompileStage,
        standalone::SourceMode,
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "aot")]
use kagari_bytecode::artifact::CompactArtifact;
use kagari_bytecode::{
    artifact::{AdmissionMode, admit},
    verify::VerifiedCompactProgram,
};
use kagari_runtime::compact::{Engine, LinkError, Program};
#[cfg(feature = "full-stdlib")]
use kagari_stdlib::log;
use kagari_stdlib::{
    portable,
    selection::{Selection, StdModule},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
#[cfg(feature = "full-stdlib")]
use std::{
    io::{self, Write},
    sync::Arc,
};

pub(crate) mod entry;

pub(crate) fn script_groups() -> Selection {
    let groups = Selection::standard();
    #[cfg(feature = "full-stdlib")]
    let groups = groups
        .iter()
        .chain([StdModule::Time, StdModule::Bytes, StdModule::Digest])
        .collect();
    groups
}

pub(crate) fn groups() -> Selection {
    let groups = script_groups();
    #[cfg(feature = "full-stdlib")]
    let groups = groups.iter().chain([StdModule::Log]).collect();
    groups
}

#[cfg(feature = "full-stdlib")]
struct Stderr;

#[cfg(feature = "full-stdlib")]
impl log::Sink for Stderr {
    fn write(&self, event: log::Event) -> bool {
        writeln!(
            io::stderr().lock(),
            "{:?} {:?} {:?} {:?}",
            event.level,
            event.target,
            event.message,
            event.fields
        )
        .is_ok()
    }
}

pub(crate) fn source_session(cancel: &CancellationToken) -> Result<SourceSession, CliError> {
    SourceSession::with_std_modules(None, groups().iter(), cancel).map_err(embedding_error)
}

#[cfg(any(feature = "aot", test))]
pub(crate) fn runtime_engine(cancel: &CancellationToken) -> Result<Engine, CliError> {
    install(groups(), cancel)
}

fn artifact_groups(verified: &VerifiedCompactProgram) -> Selection {
    let authorized: BTreeMap<_, _> = groups()
        .iter()
        .flat_map(|group| group.owners().into_iter().map(move |owner| (owner, group)))
        .collect();
    // B2 binds the whole directory, even after call elimination or before
    // publication. An importer or a module name alone requires no adapter.
    verified
        .program()
        .modules
        .iter()
        .flat_map(|module| {
            let natives = module
                .native_imports
                .iter()
                .map(|import| import.instance.module());
            let storage = module.layouts.iter().filter_map(|layout| {
                layout.native_storage()?;
                Some(layout.declaration()?.module())
            });
            natives.chain(storage)
        })
        .filter_map(|owner| authorized.get(owner).copied())
        .collect()
}

fn installation_options(selection: Selection) -> portable::InstallationOptions {
    portable::InstallationOptions {
        output: selection.contains(StdModule::Io).then(output_bindings),
        #[cfg(feature = "full-stdlib")]
        log: selection
            .contains(StdModule::Log)
            .then(|| Arc::new(Stderr) as Arc<dyn log::Sink>),
        ..Default::default()
    }
}

fn install(selection: Selection, cancel: &CancellationToken) -> Result<Engine, CliError> {
    portable::install(selection, installation_options(selection), cancel)
        .map(|providers| providers.into_engine())
        .map_err(|error| embedding_error(EmbeddingError::Registration { error }))
}

pub(crate) fn run_source(
    path: &Path,
    script: ScriptBuild,
    jit: JitMode,
    request: &Request,
) -> Result<i32, CliError> {
    let cancel = &request.cancel;
    request.plan(1);
    let target = path.display().to_string();
    if request.shell.interactive() {
        request
            .shell
            .action("Compiling", &target)
            .map_err(write_error)?;
    }
    let unit = request.unit(0, &target);
    let driver = unit.driver();
    let program = source_session(cancel)
        .and_then(|source| check_file(driver, &source, path, cancel))
        .and_then(|checked| prepare_run(driver, &checked, script, jit, cancel));
    unit.finish(program.is_ok());
    run_prepared(program, request, "", &target)
}

pub(crate) fn run_prepared(
    program: Result<Program, CliError>,
    request: &Request,
    context: &str,
    target: &str,
) -> Result<i32, CliError> {
    request.finish()?;
    match program {
        Ok(program) => {
            if !context.is_empty() || request.shell.interactive() {
                request.completed(1).map_err(write_error)?;
                request
                    .shell
                    .action("Running", target)
                    .map_err(write_error)?;
            }
            entry::run(&program, false, &request.cancel)
        }
        Err(CliError::Source(diagnostics)) => {
            Report::write_source_failure(context, &diagnostics, request).map_err(write_error)?;
            Err(CliError::Reported(1))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn check_file(
    driver: Driver<'_>,
    engine: &SourceSession,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<CheckedModule, CliError> {
    driver
        .compile_standalone(engine, path, SourceMode::SingleFile, None, cancel)
        .map(|capture| capture.checked)
        .map_err(embedding_error)
}

#[cfg(feature = "aot")]
pub(crate) fn export_artifact(
    driver: Driver<'_>,
    checked: &CheckedModule,
    script: ScriptBuild,
    cancel: &CancellationToken,
) -> Result<CompactArtifact, CliError> {
    driver
        .export(checked, script.options(cancel))
        .map_err(embedding_error)
}

pub(crate) fn prepare_run(
    driver: Driver<'_>,
    checked: &CheckedModule,
    script: ScriptBuild,
    jit: JitMode,
    cancel: &CancellationToken,
) -> Result<Program, CliError> {
    checked.require_entry().map_err(embedding_error)?;
    let program = driver
        .prepare(checked, &script.options(cancel).lowering)
        .map_err(embedding_error)?;
    link_project(driver, program, jit, cancel)
}

pub(crate) fn link_project(
    driver: Driver<'_>,
    program: VerifiedCompactProgram,
    jit: JitMode,
    cancel: &CancellationToken,
) -> Result<Program, CliError> {
    let engine = install(artifact_groups(&program), cancel)?;
    driver
        .stage(CompileStage::Linking, cancel)
        .map_err(embedding_error)?;
    link(engine, program, jit, cancel)
}

pub(crate) fn run_artifact(
    path: &Path,
    dependencies: &[PathBuf],
    jit: JitMode,
    options: OutputOptions,
) -> Result<i32, CliError> {
    let cancel = CancellationToken::default();
    let input = Artifacts::read(path, dependencies)?;
    let program = admit(
        &input.root,
        &input.dependencies(),
        AdmissionMode::Execution,
        &cancel,
    )
    .map_err(|error| input.diagnostic("load", error))?;
    drop(input);
    if program.program().entry.is_none() {
        return Err(CliError::message(
            1,
            format!(
                "cannot run `{}`: artifact has no executable entry\nhelp: build a package with a non-generic `fn main()` in the root module",
                path.display(),
            ),
        ));
    }
    let engine = install(artifact_groups(&program), &cancel)?;
    let program = link(engine, program, jit, &cancel)?;
    entry::announce(path, options)?;
    entry::run(&program, false, &cancel)
}

pub(crate) fn require_jit_feature(jit: JitMode) -> Result<(), CliError> {
    if jit != JitMode::Off && !cfg!(feature = "jit") {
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
    jit: JitMode,
    cancel: &CancellationToken,
) -> Result<Program, CliError> {
    #[cfg(feature = "jit")]
    let engine = match jit {
        JitMode::Off => engine,
        JitMode::Eager => with_jit(engine, RuntimeJitMode::Eager)
            .map_err(|error| CliError::message(1, format!("failed to initialize JIT: {error}")))?
            .require_jit_entry(),
        JitMode::Tiered => with_jit(engine, RuntimeJitMode::Tiered).map_err(|error| {
            CliError::message(1, format!("failed to initialize tiered JIT: {error}"))
        })?,
    };
    let context = if jit == JitMode::Off {
        "Compact link failed"
    } else {
        "native preparation failed"
    };
    engine
        .link(program, cancel)
        .map_err(|error| link_error(context, error))
}

fn link_error(context: &str, error: LinkError) -> CliError {
    let mut message = format!("{context}: {error}");
    if matches!(
        error,
        LinkError::HostSchema { .. }
            | LinkError::HostField { .. }
            | LinkError::NativeImport { .. }
            | LinkError::NativeStorage(_)
            | LinkError::RecordSchema(_)
    ) {
        message
            .push_str("\nLoad this package in a configured embedding host with matching bindings.");
    }
    CliError::message(1, message)
}
