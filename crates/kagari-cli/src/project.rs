//! Project commands reuse package acquisition and the SDK compilation pipeline.

mod output;
mod store;
#[cfg(test)]
mod tests;

use self::{
    output::Delivery,
    store::{Published, Target},
};
use crate::{
    CliError,
    args::{OutputOptions, ProjectAction, ProjectArgs},
    compact, embedding_error,
    progress::{Request, Unit},
    report::Report,
    toolchain::Toolchain,
};
use kagari::engine::source::{SourceSession, driver::Profile};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::ArtifactKind;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    lock::ResolutionOptions,
    manifest::MANIFEST_NAME,
    project::{ProjectDiscovery, ProjectOptions},
    snapshot::{ProgramCapture, ProgramInputs},
    workspace::MemberSelection,
};
use kagari_source::presentation::DiagnosticRecord;
use std::{
    env, fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

pub(crate) fn clean(args: &ProjectArgs, release: bool, cwd: &Path) -> Result<(), CliError> {
    store::clean_project(args, release, cwd, &CancellationToken::default())
}

pub(crate) fn run(
    action: ProjectAction,
    args: ProjectArgs,
    jit: bool,
    options: OutputOptions,
) -> Result<(), CliError> {
    let request = Request::new(
        if matches!(action, ProjectAction::Run) {
            "Compiling"
        } else {
            "Building"
        },
        options,
    );
    let mut report = Report::new(if matches!(action, ProjectAction::Run) {
        "run"
    } else {
        "build"
    });
    let result = env::current_dir()
        .map_err(io_error)
        .and_then(|cwd| run_from(action, args, jit, &cwd, &request, &mut report));
    if matches!(action, ProjectAction::Run) && report.summary.incomplete == 0 {
        if result.is_err() {
            request.finish()?;
        }
        return result;
    }
    if let Err(error) = result {
        if error.exit_code() == 2 {
            request.finish()?;
            return Err(error);
        }
        report.request_error(error);
    }
    report.complete(&request)
}

fn run_from(
    action: ProjectAction,
    args: ProjectArgs,
    jit: bool,
    cwd: &Path,
    request: &Request,
    report: &mut Report,
) -> Result<(), CliError> {
    let cancel = &request.cancel;
    let acquired = Acquisition::load(&args, cwd, request)?;
    let project = &acquired.project;
    let total = project.roots.len();
    if (matches!(
        action,
        ProjectAction::Run | ProjectAction::Build(ArtifactKind::Application)
    ) || args.output.is_some())
        && total != 1
    {
        return Err(CliError::message(
            2,
            "run, --app and --output require exactly one selected package; use -p NAME",
        ));
    }
    // No selected root may publish against a partially captured workspace.
    if !project.is_complete() {
        report.summary.incomplete += total;
        for (member, capture) in &project.roots {
            if capture.program.is_none() {
                incomplete(
                    report,
                    project.graph.members()[member].family.name(),
                    capture,
                    "module discovery is incomplete; no selected root was compiled",
                );
            }
        }
        return Ok(());
    }
    let session = acquired.session(&args, cwd, request)?;
    acquired.publish_lock(request)?;
    let mut roots = project
        .roots
        .values()
        .map(|capture| capture.program.as_ref().expect("complete project capture"));
    let ProjectAction::Build(kind) = action else {
        let inputs = roots.next().expect("one selected root");
        let name = inputs.root().family.name();
        request.plan(1);
        let unit = request.unit(0, name);
        let driver = unit.driver();
        let program = driver
            .compile_package(&session, inputs, cancel)
            .map_err(embedding_error)
            .and_then(|checked| compact::prepare_run(driver, &checked, args.script, jit, cancel));
        unit.finish(program.is_ok());
        return compact::run_prepared(program, request, name);
    };
    let workspace = acquired.workspace();
    let output = args.output.map(|path| cwd.join(path));
    let target = Target::open(
        &workspace,
        args.target_dir.map(|path| cwd.join(path)),
        args.script,
    )?;
    let toolchain = Toolchain::capture(cancel)?;
    let reuse = args
        .incremental
        .unwrap_or(args.script.profile() == Profile::Dev);
    build_roots(roots, request, report, |unit, inputs| {
        let ticket = target.begin(inputs.root(), kind, cancel)?;
        let package = session
            .package_fingerprint(inputs, cancel)
            .map_err(embedding_error)?;
        let input = toolchain.fingerprint(inputs, &package, args.script, kind, cancel)?;
        ticket.build(input, output.as_deref(), reuse, cancel, || {
            let driver = unit.driver();
            let checked = driver
                .compile_package(&session, inputs, cancel)
                .map_err(embedding_error)?;
            if checked.package_fingerprint() != Some(&package) {
                return Err(CliError::message(
                    1,
                    "compiler inputs changed during project build",
                ));
            }
            let artifact = compact::export_artifact(driver, &checked, args.script, cancel)?;
            Delivery::encode(inputs, &artifact, kind, cancel)
        })
    });
    Ok(())
}

fn build_roots<'a>(
    roots: impl ExactSizeIterator<Item = &'a ProgramInputs>,
    request: &Request,
    report: &mut Report,
    mut build: impl FnMut(&Unit<'_>, &ProgramInputs) -> Result<Published, CliError>,
) {
    let total = roots.len();
    request.plan(total);
    for (index, inputs) in roots.enumerate() {
        if request.cancel.check().is_err() {
            report.summary.incomplete += total - index;
            report.operational("", "KG_CANCELLED", "build cancelled");
            break;
        }
        let name = inputs.root().family.name();
        let unit = request.unit(index, name);
        let result = build(&unit, inputs);
        if result.as_ref().is_ok_and(|publication| publication.reused) {
            unit.fresh();
        } else {
            unit.finish(result.is_ok());
        }
        let cancelled = request.cancel.check().is_err();
        let failed = result.is_err();
        match result {
            Ok(published) => report.published(published.product, published.export),
            Err(error) => report.built(name, Err(error)),
        }
        report.flush_root(request, index + 1 < total && !cancelled);
        if failed && cancelled {
            report.summary.incomplete += total - index - 1;
            break;
        }
    }
}

/// Capture once. The command chooses whether incomplete inputs block all roots.
pub(crate) struct Acquisition {
    source: FilesystemSources,
    resolution: ResolutionOptions,
    pub project: ProjectDiscovery,
}

impl Acquisition {
    pub fn load(args: &ProjectArgs, cwd: &Path, request: &Request) -> Result<Self, CliError> {
        request.selecting();
        let (source, directory) = locate(args, cwd)?;
        let options = ProjectOptions {
            selection: if args.workspace {
                MemberSelection::Workspace
            } else if args.packages.is_empty() {
                MemberSelection::Default
            } else {
                MemberSelection::Names(args.packages.clone())
            },
            resolution: ResolutionOptions {
                locked: args.locked,
                offline: args.offline,
            },
            ..Default::default()
        };
        request.resolving();
        let project = ProjectDiscovery::load(&source, &directory, &options, &request.cancel)
            .map_err(package_error)?;
        if project.roots.is_empty() {
            return Err(CliError::message(2, "no packages selected"));
        }
        args.contracts.check_project(&project)?;
        Ok(Self {
            source,
            resolution: options.resolution,
            project,
        })
    }

    pub fn workspace(&self) -> PathBuf {
        self.source.root().join(&self.project.workspace.directory)
    }

    pub fn session(
        &self,
        args: &ProjectArgs,
        cwd: &Path,
        request: &Request,
    ) -> Result<SourceSession, CliError> {
        let mut session = compact::source_session(&request.cancel)?;
        let boundary = args.input_root.as_ref().map(|_| self.source.root());
        args.contracts
            .bind(&mut session, cwd, boundary, &request.cancel)?;
        Ok(session)
    }

    pub fn publish_lock(&self, request: &Request) -> Result<(), CliError> {
        if self.project.is_complete() {
            self.project
                .lock
                .publish(
                    &self.source,
                    &self.project.workspace.directory,
                    self.resolution,
                    &request.cancel,
                )
                .map_err(package_error)?;
        }
        Ok(())
    }
}

pub(crate) fn incomplete(
    report: &mut Report,
    member: &str,
    capture: &ProgramCapture,
    reason: &str,
) {
    for discovery in capture.discoveries.values() {
        for (source, diagnostics) in discovery.diagnostics() {
            for diagnostic in diagnostics {
                report.source_diagnostic(
                    member,
                    DiagnosticRecord::from_diagnostic(diagnostic, source),
                    source,
                );
            }
        }
        for error in discovery.errors() {
            report.operational(member, "KG_INPUT", error.to_string());
        }
    }
    for error in &capture.errors {
        report.operational(member, "KG_INPUT", error.to_string());
    }
    report.operational(member, "KG_INPUT_INCOMPLETE", reason);
}

/// The CLI admits explicitly declared local inputs on the invoking filesystem
/// volume. --input-root narrows this policy; embedding hosts always supply their
/// own provider root. Workspace ownership and path normalization stay in package.
pub(crate) fn locate(
    args: &ProjectArgs,
    cwd: &Path,
) -> Result<(FilesystemSources, String), CliError> {
    let boundary = args
        .input_root
        .as_ref()
        .map(|root| FilesystemSources::new(&cwd.join(root)).map_err(package_error))
        .transpose()?;
    let directory = if let Some(manifest) = &args.manifest {
        let manifest = cwd.join(manifest);
        if manifest.file_name().and_then(|name| name.to_str()) != Some(MANIFEST_NAME) {
            return Err(CliError::message(
                2,
                "--manifest-path must name Kagari.toml",
            ));
        }
        manifest
            .parent()
            .expect("joined manifest parent")
            .canonicalize()
            .map_err(io_error)?
    } else {
        let cwd = cwd.canonicalize().map_err(io_error)?;
        nearest_manifest(&cwd, boundary.as_ref().map(FilesystemSources::root))?
    };
    let source = match boundary {
        Some(source) => source,
        None => FilesystemSources::new(
            directory
                .ancestors()
                .last()
                .expect("absolute filesystem root"),
        )
        .map_err(package_error)?,
    };
    let relative = directory
        .strip_prefix(source.root())
        .map_err(|_| CliError::message(2, "manifest is outside --input-root"))?
        .to_str()
        .ok_or_else(|| CliError::message(2, "manifest path is not UTF-8"))?
        .replace('\\', "/");
    Ok((source, relative))
}

fn nearest_manifest(cwd: &Path, boundary: Option<&Path>) -> Result<PathBuf, CliError> {
    for directory in cwd.ancestors().take(65) {
        if boundary.is_some_and(|root| !directory.starts_with(root)) {
            break;
        }
        match fs::metadata(directory.join(MANIFEST_NAME)) {
            Ok(metadata) if metadata.is_file() => return Ok(directory.to_owned()),
            Ok(_) => return Err(CliError::message(1, "Kagari.toml is not a regular file")),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Err(CliError::message(
        2,
        "no Kagari.toml found in this directory or its permitted ancestors",
    ))
}

fn package_error(error: PackageError) -> CliError {
    CliError::message(1, error.to_string())
}

fn io_error(error: io::Error) -> CliError {
    CliError::message(1, error.to_string())
}
