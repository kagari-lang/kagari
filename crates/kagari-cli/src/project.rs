//! Project commands reuse package acquisition and the SDK compilation pipeline.

mod output;
#[cfg(test)]
mod tests;

use crate::{
    CliError,
    args::{OutputOptions, ProjectAction, ProjectArgs},
    compact, embedding_error,
    progress::Request,
    report::Report,
};
use kagari_bytecode::artifact::ArtifactKind;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    lock::ResolutionOptions,
    manifest::MANIFEST_NAME,
    project::{ProjectInputs, ProjectOptions},
    workspace::MemberSelection,
};
use std::{
    env, fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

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
    let mut report = Report::new("build");
    let result = env::current_dir()
        .map_err(io_error)
        .and_then(|cwd| run_from(action, args, jit, &cwd, &request, &mut report));
    if matches!(action, ProjectAction::Run) {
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
    request.selecting();
    let (source, directory) = locate(&args, cwd)?;
    let options = ProjectOptions {
        selection: if args.workspace {
            MemberSelection::Workspace
        } else if args.packages.is_empty() {
            MemberSelection::Default
        } else {
            MemberSelection::Names(args.packages)
        },
        resolution: ResolutionOptions {
            locked: args.locked,
            offline: args.offline,
        },
        ..Default::default()
    };
    request.resolving();
    let project =
        ProjectInputs::load(&source, &directory, &options, cancel).map_err(package_error)?;
    if project.programs().is_empty() {
        return Err(CliError::message(2, "no packages selected"));
    }
    if (matches!(
        action,
        ProjectAction::Run | ProjectAction::Build(ArtifactKind::Application)
    ) || args.output.is_some())
        && project.programs().len() != 1
    {
        return Err(CliError::message(
            2,
            "run, --app and --output require exactly one selected package; use -p NAME",
        ));
    }
    project
        .lockfile()
        .publish(
            &source,
            &project.workspace().directory,
            options.resolution,
            cancel,
        )
        .map_err(package_error)?;
    let workspace = source.root().join(&project.workspace().directory);
    let session = compact::source_session(cancel)?;
    let output = args.output.map(|path| cwd.join(path));
    let total = project.programs().len();
    request.plan(total);
    for (index, inputs) in project.programs().values().enumerate() {
        let name = inputs.root().family.name();
        let unit = request.unit(index, name);
        let driver = unit.driver();
        let checked = driver
            .compile_package(&session, inputs, cancel)
            .map_err(embedding_error);
        let ProjectAction::Build(kind) = action else {
            let program = checked.and_then(|checked| {
                compact::prepare_run(driver, &checked, args.script, jit, cancel)
            });
            unit.finish(program.is_ok());
            return compact::run_prepared(program, request, name);
        };
        let result = checked.and_then(|checked| {
            let artifact = compact::export_artifact(driver, &checked, args.script, cancel)?;
            report.products.push(output::build(
                &workspace,
                output.as_deref(),
                inputs,
                checked
                    .package_fingerprint()
                    .expect("checked package inputs"),
                &artifact,
                kind,
                cancel,
            )?);
            Ok(())
        });
        let success = result.is_ok();
        unit.finish(success);
        report.built(name, result);
        report.flush_root(request, index + 1 < total && success);
        if !success || cancel.check().is_err() {
            report.summary.incomplete += total - index - 1;
            break;
        }
    }
    Ok(())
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
