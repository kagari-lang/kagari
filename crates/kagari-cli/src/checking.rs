//! Required checks and recoverable acquisition reporting share existing SDK analysis.

use crate::{
    CliError,
    args::ProjectArgs,
    cli_engine,
    compact::Images,
    project::locate,
    read_source,
    report::{MessageFormat, Report},
    tool_config::ToolConfig,
};
use kagari::{
    engine::source::{SourceSession, analysis::SourceAnalysis},
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_lint::{
    LintError, lint,
    policy::Policy,
    registry::{LintId, RULES},
};
use kagari_package::{
    error::PackageError,
    lock::ResolutionOptions,
    project::{ProjectDiscovery, ProjectOptions},
    workspace::MemberSelection,
};
use kagari_source::{diagnostic::Severity, presentation::DiagnosticRecord};
use kagari_syntax::parser::{ParseOptions, parse};
use std::path::Path;

pub(crate) fn source(
    path: &Path,
    format: MessageFormat,
    images: Option<Images<'_>>,
) -> Result<(), CliError> {
    source_report(path, None, images).finish(format)
}

pub(crate) fn syntax_only(path: &Path, format: MessageFormat) -> Result<(), CliError> {
    let mut report = Report::new("check");
    let result = (|| {
        let source = read_source(path)?;
        let parsed = parse(&source, ParseOptions::default(), &Default::default())
            .expect("fresh cancellation token");
        let mut failed = false;
        for diagnostic in parsed.diagnostics() {
            failed |= diagnostic.severity == Severity::Error;
            report.source_diagnostic(
                source.name(),
                DiagnosticRecord::from_diagnostic(diagnostic.clone(), &source),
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
    request_error(&mut report, result);
    report.finish(format)
}

pub(crate) fn lint_source(
    path: &Path,
    format: MessageFormat,
    policy: &Policy,
    images: Option<Images<'_>>,
) -> Result<(), CliError> {
    source_report(path, Some(policy), images).finish(format)
}

fn source_report(path: &Path, policy: Option<&Policy>, images: Option<Images<'_>>) -> Report {
    let mut report = Report::new(if policy.is_some() { "lint" } else { "check" });
    let result = (|| {
        let source = read_source(path)?;
        let cancel = CancellationToken::default();
        with_source_session(images, &cancel, |session| {
            analyze(
                &mut report,
                &path.display().to_string(),
                session,
                session.analyze_source(source, &cancel),
                policy,
                &cancel,
            );
        })
    })();
    request_error(&mut report, result);
    report
}

fn with_source_session(
    images: Option<Images<'_>>,
    cancel: &CancellationToken,
    analyze: impl FnOnce(&SourceSession),
) -> Result<(), CliError> {
    match images {
        Some(images) => analyze(&images.source_session(cancel)?.0),
        None => analyze(cli_engine()?.source_session()),
    }
    Ok(())
}

pub(crate) fn lint_project(
    args: &ProjectArgs,
    cwd: &Path,
    policy: &Policy,
    images: Option<Images<'_>>,
) -> Result<(), CliError> {
    let mut report = Report::new("lint");
    let result = project_into(args, cwd, &mut report, Some(policy), images);
    request_error(&mut report, result);
    report.finish(args.message_format)
}

pub(crate) fn rule_help(rule: Option<LintId>) {
    for entry in RULES
        .iter()
        .filter(|entry| rule.is_none_or(|id| entry.id == id))
    {
        println!(
            "{} (default: {:?}, stage: {:?})",
            entry.name, entry.default_level, entry.stage
        );
        if rule.is_some() {
            println!(
                "{}\nScope: {}\n{}\nLimitations: {}",
                entry.rationale, entry.scope, entry.example, entry.limitation
            );
        }
    }
}

/// Mandatory checking and optional rules consume the very same analysis handle.
fn analyze(
    report: &mut Report,
    context: &str,
    session: &SourceSession,
    analysis: Result<SourceAnalysis, EmbeddingError>,
    policy: Option<&Policy>,
    cancel: &CancellationToken,
) -> bool {
    let mut failed = false;
    let mut cancelled = false;
    match analysis {
        Ok(analysis) => {
            if let Err(error) = analysis.check(cancel) {
                failed = true;
                cancelled = matches!(error, EmbeddingError::Cancelled);
                semantic_error(report, context, session, error);
            }
            if let Some(policy) = policy
                && !cancelled
            {
                match lint(analysis.snapshot(), analysis.root(), policy, cancel) {
                    Ok(diagnostics) => {
                        let sources = session.source_snapshot();
                        for diagnostic in diagnostics {
                            failed |= diagnostic.severity == Severity::Error;
                            report.diagnostic(context, diagnostic, &sources);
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
                        semantic_error(report, context, session, error);
                    }
                }
            }
        }
        Err(error) => {
            failed = true;
            cancelled = matches!(error, EmbeddingError::Cancelled);
            semantic_error(report, context, session, error);
        }
    }
    if failed {
        report.summary.failed += 1;
    } else {
        report.summary.succeeded += 1;
    }
    cancelled
}

pub(crate) fn project(
    args: &ProjectArgs,
    cwd: &Path,
    images: Option<Images<'_>>,
) -> Result<(), CliError> {
    project_report(args, cwd, images).finish(args.message_format)
}

pub(crate) fn project_report(args: &ProjectArgs, cwd: &Path, images: Option<Images<'_>>) -> Report {
    let mut report = Report::new("check");
    let result = project_into(args, cwd, &mut report, None, images);
    request_error(&mut report, result);
    report
}

fn project_into(
    args: &ProjectArgs,
    cwd: &Path,
    report: &mut Report,
    policy: Option<&Policy>,
    images: Option<Images<'_>>,
) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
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
    let project = ProjectDiscovery::load(&source, &directory, &options, &cancel)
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
                &cancel,
            )
            .map_err(|error| CliError::message(1, error.to_string()))?;
    }
    with_source_session(images, &cancel, |session| {
        for (member, capture) in &project.roots {
            if let Some(inputs) = &capture.program {
                if analyze(
                    report,
                    member,
                    session,
                    session.analyze_package(inputs, &cancel),
                    policy.as_ref(),
                    &cancel,
                ) {
                    break;
                }
            } else {
                report.summary.incomplete += 1;
                for discovery in capture.discoveries.values() {
                    for (source, diagnostics) in discovery.diagnostics() {
                        for diagnostic in diagnostics {
                            report.source_diagnostic(
                                member,
                                DiagnosticRecord::from_diagnostic(diagnostic.clone(), source),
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
        }
    })
}

fn acquisition_error(report: &mut Report, context: &str, error: &PackageError) {
    report.operational(context, "KG_INPUT", error.to_string());
}

fn semantic_error(
    report: &mut Report,
    context: &str,
    session: &SourceSession,
    error: EmbeddingError,
) {
    if let EmbeddingError::Diagnostics { diagnostics } = error {
        let sources = session.source_snapshot();
        for diagnostic in diagnostics {
            report.diagnostic(context, diagnostic, &sources);
        }
    } else {
        report.operational(context, &error.code(), format!("{error:?}"));
    }
}

fn request_error(report: &mut Report, result: Result<(), CliError>) {
    if let Err(error) = result {
        report.summary.incomplete += 1;
        report.summary.exit_code = error.exit_code();
        report.operational(
            "",
            if error.exit_code() == 2 {
                "KG_CONFIG"
            } else {
                "KG_INPUT"
            },
            error.to_string(),
        );
    }
}
