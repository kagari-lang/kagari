//! Required checks and recoverable acquisition reporting share existing SDK analysis.

use crate::{
    CliError,
    args::ProjectArgs,
    compact::source_session,
    embedding_error,
    progress::Request,
    project::{Acquisition, CaptureMode, incomplete, project_jobs, root_parses, store::Target},
    read_source,
    report::Report,
    tool_config::ToolConfig,
    toolchain::Toolchain,
};
use kagari::{
    engine::source::{
        analysis::SourceAnalysis,
        driver::{Driver, incremental::PackageBatch},
        observer::CompileStage,
        standalone::SourceMode,
        testing::{self, TestAnalysis},
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_lint::{LintError, lint, policy::Policy};
use kagari_package::snapshot::ProgramCapture;
use kagari_source::{diagnostic::Severity, presentation::DiagnosticRecord};
use kagari_syntax::parser::{ParseOptions, parse};
use std::path::Path;

pub(crate) fn syntax_only(path: &Path, request: &Request) -> Report {
    let mut report = Report::new("check");
    request.plan(1);
    let unit = request.unit(0, &path.display().to_string());
    let result = (|| {
        let source = read_source(path)?;
        unit.driver()
            .stage(CompileStage::Parsing, &request.cancel)
            .map_err(embedding_error)?;
        let parsed = parse(&source, ParseOptions::default(), &request.cancel)
            .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
        let mut failed = false;
        for diagnostic in parsed.diagnostics() {
            failed |= diagnostic.severity == Severity::Error;
            report.source_diagnostic(
                source.name(),
                DiagnosticRecord::from_diagnostic(diagnostic, &source),
                &source,
            );
        }
        if failed {
            report.summary.failed += 1;
        } else {
            report.summary.succeeded += 1;
        }
        Ok(())
    })();
    unit.finish(report.summary.succeeded > 0);
    if let Err(error) = result {
        report.request_error(error);
    }
    report
}

pub(crate) fn source_report(path: &Path, policy: Option<&Policy>, request: &Request) -> Report {
    let mut report = Report::new(if policy.is_some() { "lint" } else { "check" });
    let context = path.display().to_string();
    request.plan(1);
    let unit = request.unit(0, &context);
    let result = (|| {
        let cancel = &request.cancel;
        let session = source_session(cancel)?;
        let driver = unit.driver();
        let captured =
            driver.analyze_standalone(&session, path, SourceMode::SingleFile, None, cancel);
        if let Err(EmbeddingError::PackageInput { error }) = captured {
            return Err(CliError::message(1, error.to_string()));
        }
        let outcome = analyze(
            &mut report,
            &context,
            driver,
            captured.map(|(analysis, _)| Analysis::Normal(analysis)),
            policy,
            cancel,
        );
        outcome.record(&mut report);
        Ok(())
    })();
    unit.finish(report.summary.succeeded > 0);
    if let Err(error) = result {
        report.request_error(error);
    }
    report
}

enum Analysis {
    Normal(SourceAnalysis),
    Test(TestAnalysis),
}

// A root counts once. Incomplete acquisition takes priority over failed checks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Passed,
    Failed,
    Incomplete,
    Cancelled,
}

impl Outcome {
    fn record(self, report: &mut Report) {
        match self {
            Self::Passed => report.summary.succeeded += 1,
            Self::Failed => report.summary.failed += 1,
            Self::Incomplete | Self::Cancelled => report.summary.incomplete += 1,
        }
    }

    fn error(report: &mut Report, context: &str, error: EmbeddingError) -> Self {
        semantic_error(report, context, &error);
        if matches!(error, EmbeddingError::Cancelled) {
            Self::Cancelled
        } else {
            Self::Failed
        }
    }
}

/// Mandatory checking and optional rules consume the very same analysis handle.
fn analyze(
    report: &mut Report,
    context: &str,
    driver: Driver<'_>,
    analysis: Result<Analysis, EmbeddingError>,
    policy: Option<&Policy>,
    cancel: &CancellationToken,
) -> Outcome {
    let analysis = match analysis {
        Ok(value) => value,
        Err(error) => return Outcome::error(report, context, error),
    };
    let (snapshot, root, checked) = match &analysis {
        Analysis::Normal(source) => (
            source.snapshot(),
            source.root(),
            driver.check(source, cancel).map(drop),
        ),
        Analysis::Test(test) => (test.snapshot(), test.root(), test.check(cancel)),
    };
    let mut outcome = match checked {
        Ok(()) => Outcome::Passed,
        Err(error) => Outcome::error(report, context, error),
    };
    if let Some(policy) = policy
        && outcome != Outcome::Cancelled
    {
        match lint(snapshot, root, cancel).and_then(|evidence| evidence.replay(policy, cancel)) {
            Ok(diagnostics) => {
                for diagnostic in diagnostics {
                    if diagnostic.severity == Severity::Error {
                        outcome = Outcome::Failed;
                    }
                    report.diagnostic(context, diagnostic, |span| snapshot.source(span.file));
                }
            }
            Err(error) => {
                outcome = Outcome::Failed;
                let error = match error {
                    LintError::Cancelled => {
                        outcome = Outcome::Cancelled;
                        EmbeddingError::Cancelled
                    }
                    LintError::Analysis(error) => EmbeddingError::Source {
                        message: error.to_string(),
                    },
                    LintError::ModuleIdentity(error) => EmbeddingError::Source {
                        message: error.to_string(),
                    },
                };
                semantic_error(report, context, &error);
            }
        }
    }
    outcome
}

pub(crate) fn project_report(
    args: &ProjectArgs,
    cwd: &Path,
    policy: Option<&Policy>,
    request: &Request,
) -> Report {
    let mut report = Report::new(if policy.is_some() { "lint" } else { "check" });
    let result = project_into(args, cwd, &mut report, policy, request);
    if let Err(error) = result {
        report.request_error(error);
    }
    report
}

fn project_into(
    args: &ProjectArgs,
    cwd: &Path,
    report: &mut Report,
    policy: Option<&Policy>,
    request: &Request,
) -> Result<(), CliError> {
    let cancel = &request.cancel;
    let acquired = Acquisition::load(args, cwd, request, CaptureMode::Check)?;
    let project = &acquired.project;
    let workspace = acquired.workspace();
    let config = ToolConfig::load(&workspace)?;
    let policy = policy.map(|policy| {
        let mut policy = policy.clone();
        config.lint.apply(&mut policy);
        policy
    });
    let mut session = acquired.session(args, cwd, request)?;
    let parses = if args.tests {
        let parses = acquired.test_parses();
        session.configure_batch(project_jobs(args.jobs), parses.values().cloned().collect());
        parses
    } else {
        Default::default()
    };
    acquired.publish_lock(request)?;
    let jobs = project_jobs(args.jobs);
    let store = if args.incremental == Some(true) {
        Some((
            Target::open(
                &workspace,
                args.target_dir.as_ref().map(|path| cwd.join(path)),
                args.script,
            )?,
            Toolchain::capture(cancel)?,
        ))
    } else {
        None
    };
    let complete = project
        .roots
        .values()
        .filter_map(|capture| capture.program.as_ref().filter(|_| policy.is_none()))
        .collect::<Vec<_>>();
    let mut batch = PackageBatch::new(complete.into_iter(), cancel).map_err(embedding_error)?;
    let total = project.roots.len();
    request.plan(total);
    for (index, (directory, capture)) in project.roots.iter().enumerate() {
        let member = project.graph.members()[directory].family.name();
        let unit = request.unit(index, member);
        let driver = unit.driver().with_jobs(jobs);
        let test = project.test_roots.get(directory);
        let mut outcome = report.variant(test.map(|_| "normal"), |report| {
            let Some(inputs) = &capture.program else {
                return unavailable(report, member, capture);
            };
            if policy.is_some() {
                return analyze(
                    report,
                    member,
                    driver,
                    driver
                        .analyze_package(&session, inputs, cancel)
                        .map(Analysis::Normal),
                    policy.as_ref(),
                    cancel,
                );
            }
            let selected = batch.select(inputs);
            let result = match &store {
                Some((target, toolchain)) => {
                    target.check(inputs, selected.can_project(), cancel, |previous, root| {
                        let mut queries = toolchain.queries(args.script, previous, cancel);
                        queries.previous = root.into();
                        driver
                            .check_package(&session, selected, Some(queries), cancel)
                            .map(|generation| {
                                let generation = generation.expect("requested generation");
                                (generation.suppliers, generation.bytes)
                            })
                    })
                }
                None => Ok(driver
                    .check_package(&session, selected, None, cancel)
                    .map(|_| ())),
            };

            match result {
                Ok(Ok(())) => Outcome::Passed,
                Ok(Err(error)) => Outcome::error(report, member, error),
                Err(_) if cancel.check().is_err() => {
                    Outcome::error(report, member, EmbeddingError::Cancelled)
                }
                Err(error) => {
                    report.operational(member, "KG_INPUT", error.to_string());
                    Outcome::Incomplete
                }
            }
        });
        if let Some(test) = test
            && outcome != Outcome::Cancelled
            && cancel.check().is_ok()
        {
            let tested = report.variant(Some("test"), |report| {
                let Some(inputs) = &test.program else {
                    return unavailable(report, member, test);
                };
                let syntax = root_parses(inputs, &parses);
                let analysis = testing::analyze_for_tools(&session, inputs, jobs, syntax, cancel);
                analyze(
                    report,
                    member,
                    driver,
                    analysis.map(Analysis::Test),
                    policy.as_ref(),
                    cancel,
                )
            });
            outcome = outcome.max(tested);
        }
        if cancel.check().is_err() {
            outcome = Outcome::Cancelled;
        }
        outcome.record(report);
        unit.finish(outcome == Outcome::Passed);
        report.flush_root(request, index + 1 < total && outcome != Outcome::Cancelled);
        if outcome == Outcome::Cancelled || cancel.check().is_err() {
            report.summary.incomplete += total - index - 1;
            break;
        }
    }
    Ok(())
}

fn unavailable(report: &mut Report, member: &str, capture: &ProgramCapture) -> Outcome {
    incomplete(
        report,
        member,
        capture,
        "module discovery is incomplete; this root was not checked",
    );
    Outcome::Incomplete
}

pub(crate) fn semantic_error(report: &mut Report, context: &str, error: &EmbeddingError) {
    if let Some(diagnostics) = error.diagnostics() {
        report.extend(context, diagnostics);
    } else {
        report.operational(context, &error.code(), format!("{error:?}"));
    }
}
