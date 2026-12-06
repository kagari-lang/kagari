//! Six optional first-release rules over one retained HIR analysis.
//! Required language diagnostics remain the responsibility of `check_program`.

mod attributes;
pub mod policy;
pub mod registry;
mod rules;
mod usage;

use crate::{policy::Policy, registry::LintId};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, ModuleIdentityError},
};
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView};
use kagari_source::{
    identity::{FileId, FileSpan},
    presentation::DiagnosticRecord,
};
use std::{error::Error, fmt};

/// Failure to finish a lint pass. No partial findings are returned.
#[derive(Debug)]
pub enum LintError {
    Cancelled,
    Analysis(AnalysisError),
    ModuleIdentity(ModuleIdentityError),
}

impl From<Cancelled> for LintError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<AnalysisError> for LintError {
    fn from(error: AnalysisError) -> Self {
        match error {
            AnalysisError::Cancelled => Self::Cancelled,
            error => Self::Analysis(error),
        }
    }
}

impl fmt::Display for LintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("lint cancelled"),
            Self::Analysis(error) => write!(f, "{error}"),
            Self::ModuleIdentity(error) => write!(f, "{error}"),
        }
    }
}

impl Error for LintError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Cancelled => None,
            Self::Analysis(error) => Some(error),
            Self::ModuleIdentity(error) => Some(error),
        }
    }
}

pub(crate) struct Finding {
    id: LintId,
    span: FileSpan,
    module: ModuleIdentity,
    message: String,
    notes: Vec<String>,
}

/// Lints authored modules of the root package, never dependency/provider source.
/// Consumes HIR-owned eligibility and binding facts without semantic reprocessing.
/// Malformed suppression policy is always an error, independent of lint levels.
pub fn lint(
    snapshot: &ProjectView,
    root: FileId,
    policy: &Policy,
    cancel: &CancellationToken,
) -> Result<Vec<DiagnosticRecord>, LintError> {
    let Some(root) = snapshot.source(root) else {
        return Ok(Vec::new());
    };
    let package = root.module_identity().package();
    let mut findings = Vec::new();
    let mut scopes = Vec::new();
    let mut diagnostics = Vec::new();
    snapshot.analyze_modules(
        snapshot
            .package_modules(package)
            .map(|module| module.source().id()),
        cancel,
    )?;
    for file in snapshot.package_modules(package) {
        cancel.check()?;
        scopes.extend(policy::scopes(&file, &mut diagnostics, cancel)?);
        rules::collect(&file, &mut findings, cancel)?;
    }
    diagnostics.extend(policy::apply(policy, &mut scopes, findings, cancel)?);
    diagnostics.sort_by_key(|record| {
        (
            record.span.map(|span| {
                (
                    snapshot
                        .source(span.file)
                        .map(|source| source.name().to_owned()),
                    span.range.start,
                )
            }),
            record.code.clone(),
            record.message.clone(),
        )
    });
    cancel.check()?;
    Ok(diagnostics)
}

#[cfg(test)]
mod tests;
