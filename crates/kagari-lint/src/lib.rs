//! Optional rules over one retained semantic snapshot.
//! Required language diagnostics remain the responsibility of `check_program`.

mod attributes;
pub mod policy;
pub mod registry;
mod rules;
mod usage;

use crate::{
    policy::{Level, Policy},
    registry::Rule,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentityError,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
};
use kagari_source::{
    identity::{FileId, FileSpan},
    presentation::{DiagnosticLabel, DiagnosticRecord},
};
use std::{collections::BTreeSet, error::Error, fmt};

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

enum FindingKind {
    Rule {
        rule: &'static Rule,
        source_level: Option<Level>,
    },
    InvalidPolicy,
}

struct Finding {
    kind: FindingKind,
    span: Option<FileSpan>,
    message: String,
    labels: Vec<DiagnosticLabel>,
}

impl Finding {
    fn code(&self) -> &'static str {
        match self.kind {
            FindingKind::Rule { rule, .. } => rule.name,
            FindingKind::InvalidPolicy => "KG_LINT_POLICY",
        }
    }
}

/// Ordered findings for one source snapshot and selection, including suppressed rules.
///
/// The physical spans identify revisions in that capture. Recapture on source,
/// analysis or selection changes. External lint levels may change independently.
pub struct LintEvidence {
    findings: Vec<Finding>,
}

impl LintEvidence {
    /// Apply current external levels without consulting source or semantic analysis.
    /// Invalid source policy remains an error. Cancellation returns no partial report.
    pub fn replay(
        &self,
        policy: &Policy,
        cancel: &CancellationToken,
    ) -> Result<Vec<DiagnosticRecord>, LintError> {
        let mut records = Vec::new();
        for finding in &self.findings {
            cancel.check()?;
            if let Some(record) = policy.diagnostic(finding) {
                records.push(record);
            }
        }
        cancel.check()?;
        Ok(records)
    }
}

/// Capture authored modules of the root package, excluding dependency/provider source.
/// Consumes checked signatures, eligibility and binding facts without semantic reprocessing.
pub fn lint(
    snapshot: &ProjectView,
    root: FileId,
    cancel: &CancellationToken,
) -> Result<LintEvidence, LintError> {
    cancel.check()?;
    let Some(root) = snapshot.source(root) else {
        return Ok(LintEvidence {
            findings: Vec::new(),
        });
    };
    lint_modules(
        snapshot,
        snapshot
            .package_modules(root.module_identity().package())
            .collect(),
        cancel,
    )
}

/// Capture only the requested physical source files, including their inline modules.
/// Enclosing module declaration policies participate without checking ancestor bodies.
/// Related locations may refer to other files in the same package.
pub fn lint_files(
    snapshot: &ProjectView,
    files: impl IntoIterator<Item = FileId>,
    cancel: &CancellationToken,
) -> Result<LintEvidence, LintError> {
    let origins = files.into_iter().collect::<BTreeSet<_>>();
    let mut selected = Vec::new();
    for module in snapshot.modules() {
        cancel.check()?;
        if origins.contains(&module.source().origin_id()) {
            selected.push(module);
        }
    }
    lint_modules(snapshot, selected, cancel)
}

fn lint_modules(
    snapshot: &ProjectView,
    selected: Vec<ModuleView<'_>>,
    cancel: &CancellationToken,
) -> Result<LintEvidence, LintError> {
    let mut findings = Vec::new();
    let mut scopes = Vec::new();
    let modules = selected
        .iter()
        .map(ModuleView::identity)
        .collect::<BTreeSet<_>>();
    let mut ancestors = BTreeSet::new();
    for module in &modules {
        let mut parent = module.parent();
        while let Some(identity) = parent {
            cancel.check()?;
            if modules.contains(&identity) || ancestors.contains(&identity) {
                break;
            }
            parent = identity.parent();
            ancestors.insert(identity);
        }
    }
    for ancestor in ancestors {
        if let Some(module) = snapshot.module_by_identity(&ancestor) {
            scopes.extend(policy::scopes(&module, None, cancel)?);
        }
    }
    snapshot.analyze_modules(selected.iter().map(|module| module.source().id()), cancel)?;
    for file in &selected {
        cancel.check()?;
        scopes.extend(policy::scopes(file, Some(&mut findings), cancel)?);
    }
    policy::order_scopes(&mut scopes);
    for file in selected {
        cancel.check()?;
        let start = findings.len();
        rules::collect(snapshot, &file, &mut findings, cancel)?;
        policy::apply_source(
            &scopes,
            file.source().module_identity(),
            &mut findings[start..],
            cancel,
        )?;
    }
    let location = |finding: &Finding| {
        finding.span.map(|span| {
            (
                snapshot.source(span.file).map(|source| source.name()),
                span.range.start,
            )
        })
    };
    findings.sort_by(|a, b| {
        location(a)
            .cmp(&location(b))
            .then_with(|| a.code().cmp(b.code()))
            .then_with(|| a.message.cmp(&b.message))
    });
    cancel.check()?;
    Ok(LintEvidence { findings })
}

#[cfg(test)]
mod tests;
