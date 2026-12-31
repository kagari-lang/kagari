//! Project commands reuse package acquisition and the SDK compilation pipeline.

pub(crate) mod store;
#[cfg(test)]
mod tests;
pub(crate) mod watch;

use self::store::{Published, Reuse, Target};
use crate::{
    CliError,
    args::{JitMode, OutputOptions, ProjectAction, ProjectArgs},
    compact,
    delivery::Delivery,
    embedding_error,
    progress::{Operation, Request, Unit, write_error},
    report::{Report, terminal::shell::TerminalShell},
    toolchain::Toolchain,
};
use kagari::engine::source::{
    SourceSession,
    driver::{Profile, incremental::PackageBatch},
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    lock::ResolutionOptions,
    manifest::MANIFEST_NAME,
    project::{ProjectDiscovery, ProjectOptions},
    snapshot::{ProgramCapture, ProgramInputs},
    workspace::MemberSelection,
};
use kagari_source::{
    diagnostic::Severity,
    presentation::{DiagnosticRecord, DiagnosticReport},
};
use kagari_syntax::parser::Parse;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env, fs,
    io::{self, ErrorKind},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    thread::available_parallelism,
};

pub(crate) fn project_jobs(jobs: Option<NonZeroUsize>) -> NonZeroUsize {
    jobs.unwrap_or_else(|| available_parallelism().unwrap_or(NonZeroUsize::MIN))
}

pub(crate) fn clean(
    args: &ProjectArgs,
    release: bool,
    cwd: &Path,
    options: OutputOptions,
) -> Result<(), CliError> {
    let removed = store::clean_project(args, release, cwd, &CancellationToken::default())?;
    let shell = TerminalShell::new(options);
    let count = removed.files;
    let size = removed.bytes;
    let detail = match size {
        0 => String::new(),
        1 => ", 1 byte total".into(),
        2..1024 => format!(", {size} bytes total"),
        1024..1048576 => format!(", {:.1} KiB total", size as f64 / 1024.0),
        _ => format!(", {:.1} MiB total", size as f64 / 1048576.0),
    };
    let noun = if count == 1 { "file" } else { "files" };
    shell
        .action("Removed", format_args!("{count} {noun}{detail}"))
        .map_err(write_error)
}

pub(crate) fn run(
    action: ProjectAction,
    args: ProjectArgs,
    jit: JitMode,
    options: OutputOptions,
) -> Result<i32, CliError> {
    let request = Request::new(
        if matches!(action, ProjectAction::Run) {
            Operation::Compile(args.script)
        } else {
            Operation::Build(args.script)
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
    report.complete(&request)?;
    Ok(0)
}

fn run_from(
    action: ProjectAction,
    args: ProjectArgs,
    jit: JitMode,
    cwd: &Path,
    request: &Request,
    report: &mut Report,
) -> Result<i32, CliError> {
    let cancel = &request.cancel;
    let reuse = match (args.incremental, args.script.profile()) {
        (Some(false), _) => Reuse::Bypass,
        (None, Profile::Release) => Reuse::Exact,
        _ => Reuse::Incremental,
    };
    let mode = if reuse == Reuse::Bypass {
        CaptureMode::Check
    } else {
        CaptureMode::Reuse
    };
    let acquired = Acquisition::load(&args, cwd, request, mode)?;
    let project = &acquired.project;
    let total = project.roots.len();
    if (matches!(action, ProjectAction::Run) || args.output.is_some()) && total != 1 {
        return Err(CliError::message(
            2,
            "run and --output require exactly one selected package. Use -p NAME",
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
        return Ok(0);
    }
    let session = acquired.session(&args, cwd, request)?;
    acquired.publish_lock(request)?;
    let mut roots = project
        .roots
        .values()
        .map(|capture| capture.program.as_ref().expect("complete project capture"));
    let kind = action.kind();
    let workspace = acquired.workspace();
    let output = args.output.map(|path| cwd.join(path));
    let target = Target::open(
        &workspace,
        args.target_dir.map(|path| cwd.join(path)),
        args.script,
    )?;
    let toolchain = Toolchain::capture(cancel)?;
    let jobs = project_jobs(args.jobs);
    let mut batch = PackageBatch::new(roots.clone(), cancel).map_err(embedding_error)?;
    let mut build = |unit: &Unit<'_>, inputs: &ProgramInputs| {
        let status = |verb| {
            request
                .shell
                .action(
                    verb,
                    format_args!("{} v{}", inputs.root().family.name(), inputs.root().version),
                )
                .map_err(write_error)
        };
        let selected = batch.select(inputs);
        let _root = observe::span("project.root");
        observe::peak("project.jobs", jobs.get());
        let ticket = target.begin(inputs, action, jobs, cancel)?;
        let package = session
            .package_fingerprint(inputs, cancel)
            .map_err(embedding_error)?;
        let input = toolchain.fingerprint(inputs, &package, args.script, kind, cancel)?;
        let published = ticket.build(
            input,
            output.as_deref(),
            reuse,
            selected.can_project(),
            cancel,
            |previous, ticket, prior| {
                status(if action == ProjectAction::Run {
                    "Compiling"
                } else {
                    "Building"
                })?;
                let driver = unit.driver().with_jobs(jobs);
                let options = args.script.options(cancel);
                let queries = (reuse == Reuse::Incremental)
                    .then(|| toolchain.queries(args.script, previous, cancel));
                let mut dependencies = Vec::new();
                let selected = if let Some((bytes, delivery)) = &prior {
                    dependencies.extend(delivery.dependencies.iter().map(|(_, b)| b.as_slice()));
                    selected.with_previous_output(
                        bytes,
                        &delivery.root,
                        &dependencies,
                        Some(ticket.output_limit()),
                        cancel,
                    )
                } else if reuse == Reuse::Incremental {
                    selected.with_previous_output(
                        &[],
                        &[],
                        &[],
                        Some(ticket.output_limit()),
                        cancel,
                    )
                } else {
                    selected
                };
                let selected = if action == ProjectAction::Run {
                    selected.requiring_entry()
                } else {
                    selected
                };
                let mut product = driver
                    .build_package(&session, selected, options, queries)
                    .map_err(embedding_error)?;
                if product.fingerprint != package {
                    return Err(CliError::message(
                        1,
                        "compiler inputs changed during project build",
                    ));
                }
                let (delivery, record) =
                    Delivery::project(inputs, &mut product, kind, args.verify_export, cancel)?;
                ticket.output_inputs = record;
                let sessions = product
                    .generation
                    .take()
                    .map(|generation| generation.suppliers);
                if action == ProjectAction::Run {
                    ticket.program = Some(product.into_artifact().into_parts().0);
                }
                Ok((delivery, sessions))
            },
        )?;
        if published.reused {
            status("Fresh")?;
        }
        Ok(published)
    };
    if action == ProjectAction::Run {
        let inputs = roots.next().expect("one selected root");
        let name = inputs.root().family.name();
        request.plan(1);
        let unit = request.unit(0, name);
        let result = build(&unit, inputs);
        let fresh = result.as_ref().is_ok_and(|published| published.reused);
        let program = result.and_then(|published| {
            published.export?;
            let verified = published
                .program
                .expect("run retained the verified package");
            compact::link_project(unit.capture_driver(), verified, jit, cancel)
        });
        if fresh && program.is_ok() {
            unit.fresh();
        } else {
            unit.finish(program.is_ok());
        }
        return compact::run_prepared(program, request, name, name);
    }
    build_roots(roots, request, report, build);
    Ok(0)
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
        let cancelled = request.cancel.check().is_err();
        let failed = result.is_err();
        match result {
            Ok(published) => {
                if published.reused {
                    unit.fresh();
                } else {
                    unit.finish(true);
                }
                report.published(published.product, published.export);
            }
            Err(CliError::Source(diagnostics))
                if !cancelled
                    && let Some(blockers) = blocking_dependencies(inputs, &diagnostics) =>
            {
                unit.skipped();
                report.summary.incomplete += 1;
                report.extend(name, &diagnostics);
                report.operational(
                    name,
                    "KG_BLOCKED",
                    format!("cannot build {name} because checking failed in {blockers}"),
                );
            }
            Err(error) => {
                unit.finish(false);
                report.built(name, Err(error));
            }
        }
        report.flush_root(request, index + 1 < total && !cancelled);
        if failed && cancelled {
            report.summary.incomplete += total - index - 1;
            break;
        }
    }
}

// The checked program has already selected the participating closure. Inspect
// only primary error owners. An error in the root itself (or an unknown owner)
// is a root failure, even if other diagnostics point into dependencies.
fn blocking_dependencies(inputs: &ProgramInputs, report: &DiagnosticReport) -> Option<String> {
    let dependencies = inputs
        .packages()
        .keys()
        .filter(|selection| *selection != inputs.root())
        .map(|selection| (selection.family.package_id(), selection))
        .collect::<BTreeMap<_, _>>();
    let mut blocked = BTreeSet::new();
    for record in report
        .records()
        .iter()
        .filter(|record| record.severity == Severity::Error)
    {
        let source = report.source(record.span?)?;
        let selection = dependencies.get(source.module_identity().package())?;
        blocked.insert(format!("{}@{}", selection.family.name(), selection.version));
    }
    (!blocked.is_empty()).then(|| blocked.into_iter().collect::<Vec<_>>().join(", "))
}

/// Choose the root variant and whether to retain parses for immediate checking.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureMode {
    Check,
    Reuse,
    Tests,
}

/// Capture once. The command chooses whether incomplete inputs block all roots.
pub(crate) struct Acquisition {
    source: FilesystemSources,
    resolution: ResolutionOptions,
    pub project: ProjectDiscovery,
}

impl Acquisition {
    pub fn load(
        args: &ProjectArgs,
        cwd: &Path,
        request: &Request,
        mode: CaptureMode,
    ) -> Result<Self, CliError> {
        let _stage = observe::span("project.acquire");
        request.selecting();
        let (source, directory) = locate(args, cwd)?;
        Self::discover(args, request, source, &directory, mode)
    }

    fn discover(
        args: &ProjectArgs,
        request: &Request,
        mut source: FilesystemSources,
        directory: &str,
        mode: CaptureMode,
    ) -> Result<Self, CliError> {
        source.set_jobs(project_jobs(args.jobs));
        // Delivery hits never enter Sema. Retaining the full syntax tree
        // speculatively raises their peak even if dropped before verification.
        if mode != CaptureMode::Reuse {
            source.collect_parses();
        }
        let options = ProjectOptions {
            test: mode == CaptureMode::Tests,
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
        let project = if args.tests {
            ProjectDiscovery::load_with_tests(&source, directory, &options, &request.cancel)
        } else {
            ProjectDiscovery::load(&source, directory, &options, &request.cancel)
        }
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

    /// Index physical syntax once for independent test-root sessions.
    pub fn test_parses(&self) -> HashMap<String, Parse> {
        self.source
            .take_parses()
            .into_iter()
            .map(|parse| (parse.source().name().to_owned(), parse))
            .collect()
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
        let _stage = observe::span("project.providers");
        self.bind(
            compact::source_session(&request.cancel)?,
            args,
            cwd,
            request,
        )
    }

    fn bind(
        &self,
        mut session: SourceSession,
        args: &ProjectArgs,
        cwd: &Path,
        request: &Request,
    ) -> Result<SourceSession, CliError> {
        if !args.tests {
            session.configure_batch(project_jobs(args.jobs), self.source.take_parses());
        }
        let boundary = args.input_root.as_ref().map(|_| self.source.root());
        args.contracts
            .bind(&mut session, cwd, boundary, &request.cancel)?;
        Ok(session)
    }

    pub fn publish_lock(&self, request: &Request) -> Result<(), CliError> {
        let _stage = observe::span("project.lock");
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

pub(crate) fn root_parses(inputs: &ProgramInputs, parses: &HashMap<String, Parse>) -> Vec<Parse> {
    inputs
        .packages()
        .values()
        .flat_map(|package| package.tree().files.values())
        .filter_map(|file| parses.get(&file.origin).cloned())
        .collect()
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
        "no Kagari.toml found in this directory or its permitted ancestors\nhelp: run `kg init` here or use --manifest-path <path/to/Kagari.toml>",
    ))
}

fn package_error(error: PackageError) -> CliError {
    CliError::message(1, error.to_string())
}

fn io_error(error: io::Error) -> CliError {
    CliError::message(1, error.to_string())
}
