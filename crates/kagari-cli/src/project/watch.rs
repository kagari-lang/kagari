//! One invocation owns an immutable package followed by ordered binary updates.
//! The consumer supplies its own Host callbacks and module publication authority.

use super::{Acquisition, CaptureMode, io_error, locate, package_error, project_jobs};
use crate::{
    CliError,
    args::{OutputOptions, ProjectArgs},
    compact, embedding_error,
    progress::{Operation, Request, write_error},
    report::{Report, terminal::Progress},
};
use kagari::engine::source::{SourceSession, watch::PatchCompiler};
use kagari_package::{
    modules::ModuleOutline,
    snapshot::ProgramInputs,
    storage::{directory, publication::Staged, store_path},
};
use kagari_source::presentation::{DiagnosticRecord, DiagnosticReport};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process,
    sync::Arc,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) fn run(
    args: &ProjectArgs,
    cwd: &Path,
    mut options: OutputOptions,
) -> Result<i32, CliError> {
    options.progress = Progress::Never;
    let request = Request::new(Operation::Diagnostics, options);
    let initial = Acquisition::load(args, cwd, &request, CaptureMode::Check)?;
    let inputs = selected(&initial)?;
    let providers = compact::source_session(&request.cancel)?;
    let session = initial.bind(providers.new_session(), args, cwd, &request)?;
    let (mut compiler, packages) = PatchCompiler::start(
        &session,
        inputs,
        args.script.options(&request.cancel),
        project_jobs(args.jobs),
    )
    .map_err(embedding_error)?;
    initial.publish_lock(&request)?;
    let output = destination(args, cwd, &initial.workspace())?;
    let mut poller = Poller {
        providers,
        outlines: outlines(&initial),
        rejected: None,
    };
    drop(initial);
    drop(session);
    let (root, dependencies) = packages.split_first().expect("verified root");
    for (index, dep) in dependencies.iter().enumerate() {
        publish(&output, &format!("dep-{index}.kbc"), &dep.bytes, &request)?;
    }
    publish(&output, "root.kbc", &root.bytes, &request)?;
    drop(packages);

    let mut sequence = 0_u64;
    let mut failure = None;
    loop {
        thread::sleep(Duration::from_millis(200));
        request
            .cancel
            .check()
            .map_err(|_| CliError::message(1, "watch cancelled"))?;
        let next = match poller.poll(&compiler, args, cwd, &request) {
            Ok(candidate) => {
                failure = None;
                candidate
            }
            Err(error) => {
                // Editors can save incomplete text. Keep the last published
                // predecessor and avoid printing the same error on every poll.
                let message = diagnostic_key(&error);
                if failure.as_ref() != Some(&message) {
                    match &error {
                        CliError::Source(report) => {
                            Report::write_source_failure("", report, &request)
                                .map_err(write_error)?
                        }
                        _ => writeln!(io::stderr().lock(), "{error}").map_err(write_error)?,
                    }
                    failure = Some(message);
                }
                continue;
            }
        };
        let Some((successor, bytes)) = next else {
            continue;
        };
        sequence = sequence
            .checked_add(1)
            .ok_or_else(|| CliError::message(1, "watch sequence exhausted"))?;
        publish(&output, &format!("{sequence}.kpat"), &bytes, &request)?;
        compiler = successor;
    }
}

fn diagnostic_key(error: &CliError) -> String {
    let CliError::Source(report) = error else {
        return error.to_string();
    };
    let mut key = String::new();
    for record in report.records() {
        let location = record
            .span
            .map(|span| (report.source(span).map(|source| source.name()), span.range));
        key.push_str(&format!(
            "{location:?} {} {}\n",
            record.code, record.message
        ));
    }
    key
}

fn outlines(acquired: &Acquisition) -> Arc<BTreeMap<String, ModuleOutline>> {
    Arc::new(
        acquired
            .project
            .roots
            .values()
            .flat_map(|root| root.discoveries.values())
            .flat_map(|discovery| discovery.outlines())
            .map(|(path, outline)| (path.clone(), outline.clone()))
            .collect(),
    )
}

struct Poller {
    providers: SourceSession,
    outlines: Arc<BTreeMap<String, ModuleOutline>>,
    rejected: Option<String>,
}

impl Poller {
    fn poll(
        &mut self,
        compiler: &PatchCompiler,
        args: &ProjectArgs,
        cwd: &Path,
        request: &Request,
    ) -> Result<Option<(PatchCompiler, Vec<u8>)>, CliError> {
        let (mut source, directory) = locate(args, cwd)?;
        source.reuse_outlines(self.outlines.clone());
        let acquired =
            Acquisition::discover(args, request, source, &directory, CaptureMode::Check)?;
        self.outlines = outlines(&acquired);
        let inputs = selected(&acquired)?;
        let session = acquired.bind(self.providers.new_session(), args, cwd, request)?;
        // Re-read contracts and resolution even on a failed edit. Only a complete
        // compiler input identity can rule out a change that repairs the failure.
        if let Some(rejected) = &self.rejected
            && *rejected
                == session
                    .package_fingerprint(inputs, &request.cancel)
                    .map_err(embedding_error)?
        {
            return Ok(None);
        }
        self.rejected = None;
        let next = compiler
            .prepare(&session, inputs, &request.cancel)
            .map_err(|error| {
                self.rejected = session.package_fingerprint(inputs, &request.cancel).ok();
                embedding_error(error)
            })?;
        if next.is_some() {
            acquired.publish_lock(request)?;
        }
        Ok(next)
    }
}

fn selected(acquired: &Acquisition) -> Result<&ProgramInputs, CliError> {
    let mut roots = acquired.project.roots.values();
    let (Some(capture), None) = (roots.next(), roots.next()) else {
        return Err(CliError::message(
            2,
            "--watch requires exactly one package. Use -p NAME",
        ));
    };
    if let Some(inputs) = &capture.program {
        return Ok(inputs);
    }
    for discovery in capture.discoveries.values() {
        if let Some((source, diagnostics)) = discovery.diagnostics().first() {
            let records = diagnostics
                .iter()
                .map(|d| DiagnosticRecord::from_diagnostic(d, source))
                .collect();
            return Err(CliError::Source(DiagnosticReport::capture(records, |_| {
                Some(source)
            })));
        }
    }
    let error = capture.errors.first().or_else(|| {
        capture
            .discoveries
            .values()
            .find_map(|d| d.errors().first())
    });
    Err(error
        .cloned()
        .map(package_error)
        .unwrap_or_else(|| CliError::message(1, "incomplete source capture")))
}

fn destination(args: &ProjectArgs, cwd: &Path, workspace: &Path) -> Result<PathBuf, CliError> {
    let path = if let Some(dir) = &args.output {
        external_path(cwd, dir, workspace)?
    } else {
        let target = match &args.target_dir {
            Some(dir) => external_path(cwd, dir, workspace)?,
            None => workspace.join("target"),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        target
            .join("kagari/watch")
            .join(format!("{}-{now}", process::id()))
    };
    let parent = path
        .parent()
        .ok_or_else(|| CliError::message(2, "expected a new watch directory"))?;
    directory(parent, true)?;
    fs::create_dir(&path).map_err(|error| {
        CliError::message(
            1,
            format!(
                "cannot create new watch directory '{}': {error}",
                path.display()
            ),
        )
    })?;
    Ok(path)
}

// Compare from a canonical existing ancestor even when the output tree
// does not exist yet. On Windows cwd and workspace can use different prefixes.
fn external_path(cwd: &Path, dir: &Path, workspace: &Path) -> Result<PathBuf, CliError> {
    let path = store_path(&cwd.join(dir))?;
    let mut existing = path.as_path();
    while !directory(existing, false)? {
        existing = existing
            .parent()
            .ok_or_else(|| CliError::message(2, "missing output ancestor"))?;
    }
    let resolved = existing
        .canonicalize()
        .map_err(io_error)?
        .join(path.strip_prefix(existing).expect("ancestor"));
    let managed = workspace
        .canonicalize()
        .map_err(io_error)?
        .join("target")
        .join("kagari");
    if resolved.ancestors().any(|ancestor| {
        ancestor == managed
            || (cfg!(windows)
                && ancestor
                    .as_os_str()
                    .eq_ignore_ascii_case(managed.as_os_str()))
    }) {
        return Err(CliError::message(
            2,
            "watch output overlaps the managed store",
        ));
    }
    Ok(path)
}

fn publish(dir: &Path, name: &str, bytes: &[u8], request: &Request) -> Result<(), CliError> {
    if !directory(dir, false)? {
        return Err(CliError::message(1, "watch directory disappeared"));
    }
    let path = dir.join(name);
    let staged = Staged::write_parts(&path, &[bytes], &request.cancel)?;
    request
        .cancel
        .check()
        .map_err(|_| CliError::message(1, "watch cancelled"))?;
    staged.link(&path).map_err(io_error)?;
    request
        .shell
        .action("Published", path.display())
        .map_err(write_error)
}
