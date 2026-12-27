//! Required checks and recoverable acquisition reporting share existing SDK analysis.

use crate::{
    CliError,
    args::ProjectArgs,
    compact::source_session,
    embedding_error,
    progress::Request,
    project::{Acquisition, CaptureMode, incomplete, project_jobs, store::Target},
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
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_lint::{LintError, lint, policy::Policy};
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
        analyze(
            &mut report,
            &context,
            driver,
            captured.map(|(analysis, _)| analysis),
            policy,
            cancel,
        );
        Ok(())
    })();
    unit.finish(report.summary.succeeded > 0);
    if let Err(error) = result {
        report.request_error(error);
    }
    report
}

/// Mandatory checking and optional rules consume the very same analysis handle.
fn analyze(
    report: &mut Report,
    context: &str,
    driver: Driver<'_>,
    analysis: Result<SourceAnalysis, EmbeddingError>,
    policy: Option<&Policy>,
    cancel: &CancellationToken,
) -> bool {
    let mut failed = false;
    let mut cancelled = false;
    match analysis {
        Ok(analysis) => {
            if let Err(error) = driver.check(&analysis, cancel) {
                failed = true;
                cancelled = matches!(error, EmbeddingError::Cancelled);
                semantic_error(report, context, &error);
            }
            if let Some(policy) = policy
                && !cancelled
            {
                match lint(analysis.snapshot(), analysis.root(), cancel)
                    .and_then(|evidence| evidence.replay(policy, cancel))
                {
                    Ok(diagnostics) => {
                        for diagnostic in diagnostics {
                            failed |= diagnostic.severity == Severity::Error;
                            report.diagnostic(context, diagnostic, |span| {
                                analysis.snapshot().source(span.file)
                            });
                        }
                    }
                    Err(error) => {
                        failed = true;
                        let error = match error {
                            LintError::Cancelled => {
                                cancelled = true;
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
        }
        Err(error) => {
            failed = true;
            cancelled = matches!(error, EmbeddingError::Cancelled);
            semantic_error(report, context, &error);
        }
    }
    if failed {
        report.summary.failed += 1;
    } else {
        report.summary.succeeded += 1;
    }
    cancelled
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
    let session = acquired.session(args, cwd, request)?;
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
    for (index, (member, capture)) in project.roots.iter().enumerate() {
        let member = project.graph.members()[member].family.name();
        let unit = request.unit(index, member);
        let succeeded = report.summary.succeeded;
        let mut cancelled = false;
        if let Some(inputs) = &capture.program {
            let driver = unit.driver().with_jobs(jobs);
            if policy.is_some() {
                cancelled = analyze(
                    report,
                    member,
                    driver,
                    driver.analyze_package(&session, inputs, cancel),
                    policy.as_ref(),
                    cancel,
                );
            } else {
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
                    Ok(Ok(())) => report.summary.succeeded += 1,
                    Err(_) if cancel.check().is_err() => {
                        cancelled = true;
                        report.summary.incomplete += 1;
                        semantic_error(report, member, &EmbeddingError::Cancelled);
                    }
                    Err(error) => {
                        report.summary.incomplete += 1;
                        report.operational(member, "KG_INPUT", error.to_string());
                    }
                    Ok(Err(error)) => {
                        report.summary.failed += 1;
                        cancelled = matches!(error, EmbeddingError::Cancelled);
                        semantic_error(report, member, &error);
                    }
                }
            }
        } else {
            report.summary.incomplete += 1;
            incomplete(
                report,
                member,
                capture,
                "module discovery is incomplete; this root was not checked",
            );
        }
        unit.finish(report.summary.succeeded > succeeded);
        report.flush_root(request, index + 1 < total && !cancelled);
        if cancelled || cancel.check().is_err() {
            report.summary.incomplete += total - index - 1;
            break;
        }
    }
    Ok(())
}

pub(crate) fn semantic_error(report: &mut Report, context: &str, error: &EmbeddingError) {
    if let Some(diagnostics) = error.diagnostics() {
        report.extend(context, diagnostics);
    } else {
        report.operational(context, &error.code(), format!("{error:?}"));
    }
}
