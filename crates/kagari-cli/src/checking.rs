//! Required checks and recoverable acquisition reporting share existing SDK analysis.

use crate::{
    CliError, args::ProjectArgs, compact::source_session, embedding_error, progress::Request,
    project::locate, read_source, report::Report, tool_config::ToolConfig,
};
use kagari::{
    engine::source::{
        analysis::SourceAnalysis, driver::Driver, observer::CompileStage, standalone::SourceMode,
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_lint::{LintError, lint, policy::Policy};
use kagari_package::{
    error::PackageError,
    lock::ResolutionOptions,
    project::{ProjectDiscovery, ProjectOptions},
    workspace::MemberSelection,
};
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
        let captured =
            unit.driver()
                .analyze_standalone(&session, path, SourceMode::SingleFile, None, cancel);
        if let Err(EmbeddingError::PackageInput { error }) = captured {
            return Err(CliError::message(1, error.to_string()));
        }
        analyze(
            &mut report,
            &context,
            unit.driver(),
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
    let project = ProjectDiscovery::load(&source, &directory, &options, cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let workspace = source.root().join(&project.workspace.directory);
    let config = ToolConfig::load(&workspace)?;
    let policy = policy.map(|policy| {
        let mut policy = policy.clone();
        config.lint.apply(&mut policy);
        policy
    });
    if project.roots.is_empty() {
        return Err(CliError::message(2, "no packages selected"));
    }
    if project.is_complete() {
        project
            .lock
            .publish(
                &source,
                &project.workspace.directory,
                options.resolution,
                cancel,
            )
            .map_err(|error| CliError::message(1, error.to_string()))?;
    }
    let session = source_session(cancel)?;
    let total = project.roots.len();
    request.plan(total);
    for (index, (member, capture)) in project.roots.iter().enumerate() {
        let member = project.graph.members()[member].family.name();
        let unit = request.unit(index, member);
        let succeeded = report.summary.succeeded;
        let mut cancelled = false;
        if let Some(inputs) = &capture.program {
            cancelled = analyze(
                report,
                member,
                unit.driver(),
                unit.driver().analyze_package(&session, inputs, cancel),
                policy.as_ref(),
                cancel,
            );
        } else {
            report.summary.incomplete += 1;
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
                    acquisition_error(report, member, error);
                }
            }
            for error in &capture.errors {
                acquisition_error(report, member, error);
            }
            report.operational(
                member,
                "KG_INPUT_INCOMPLETE",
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

fn acquisition_error(report: &mut Report, context: &str, error: &PackageError) {
    report.operational(context, "KG_INPUT", error.to_string());
}

fn semantic_error(report: &mut Report, context: &str, error: &EmbeddingError) {
    if let Some(diagnostics) = error.diagnostics() {
        report.extend(context, diagnostics);
    } else {
        report.operational(context, &error.code(), format!("{error:?}"));
    }
}
