//! Presentation-neutral diagnostics, independent of semantic analysis and runtime.

use crate::{
    diagnostic::{Diagnostic, Severity},
    identity::{FileId, FileSpan},
    source::SourceFile,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

/// Detached diagnostics and the source revisions referenced by their locations.
/// Clones share the records and captured text until the final report is dropped.
#[derive(Clone)]
pub struct DiagnosticReport(Arc<ReportData>);

struct ReportData {
    records: Vec<DiagnosticRecord>,
    sources: BTreeMap<FileId, SourceFile>,
}

impl fmt::Debug for DiagnosticReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiagnosticReport")
            .field("records", &self.records())
            .finish_non_exhaustive()
    }
}

impl DiagnosticReport {
    /// Capture the origins of records from one immutable analysis snapshot.
    /// Each physical revision is queried once, including origins of copied ranges.
    /// Missing sources leave the corresponding diagnostics available without text.
    pub fn capture<'a>(
        records: Vec<DiagnosticRecord>,
        mut lookup: impl FnMut(FileId) -> Option<&'a SourceFile>,
    ) -> Self {
        let origins = records
            .iter()
            .flat_map(DiagnosticRecord::locations)
            .map(|span| (span.file, span.revision))
            .collect::<BTreeSet<_>>();
        let sources = origins
            .into_iter()
            .filter_map(|(id, revision)| {
                let source = lookup(id)?;
                (source.origin_id() == id && source.revision() == revision)
                    .then(|| (id, source.clone_without_copies()))
            })
            .collect();
        Self(Arc::new(ReportData { records, sources }))
    }

    /// The original diagnostic order, before any display-specific sorting.
    pub fn records(&self) -> &[DiagnosticRecord] {
        &self.0.records
    }

    /// Resolve a physical location only against its own revision and valid UTF-8 range.
    pub fn source(&self, span: FileSpan) -> Option<&SourceFile> {
        let source = self.0.sources.get(&span.file)?;
        if source.revision() != span.revision {
            return None;
        }
        source.text().get(span.range.start..span.range.end)?;
        Some(source)
    }

    /// Borrow the exact authored text at a primary, label or edit location.
    pub fn excerpt(&self, span: FileSpan) -> Option<&str> {
        let source = self.source(span)?;
        Some(&source.text()[span.range.start..span.range.end])
    }
}

/// A final-severity diagnostic with revision-bound locations, labels and notes.
/// Language producers retain typed errors internally and adapt them at their
/// reporting boundary; optional tools may construct records with their own codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRecord {
    pub severity: Severity,
    pub code: String,
    /// Compiler rule slug. Lints and operational reports use their own codes.
    pub slug: Option<&'static str>,
    pub span: Option<FileSpan>,
    pub message: String,
    pub notes: Vec<String>,
    pub labels: Vec<DiagnosticLabel>,
}

impl DiagnosticRecord {
    fn locations(&self) -> impl Iterator<Item = FileSpan> + '_ {
        self.span
            .into_iter()
            .chain(self.labels.iter().map(|label| label.span))
    }

    /// Binds a language diagnostic to the captured source that produced its ranges.
    /// Invalid ranges become spanless; consumers must still validate identity and
    /// revision before looking up excerpts in another retained source collection.
    pub fn from_diagnostic(diagnostic: Diagnostic, source: &SourceFile) -> Self {
        let span = diagnostic.span.and_then(|span| source.span(span));
        Self::bind(diagnostic, span)
    }

    /// Preserve a typed cause from a stage without a verifiable source origin.
    pub fn without_source(diagnostic: Diagnostic) -> Self {
        Self::bind(diagnostic, None)
    }

    fn bind(diagnostic: Diagnostic, span: Option<FileSpan>) -> Self {
        let spec = diagnostic.kind.spec();
        Self {
            severity: diagnostic.severity,
            code: spec.code.as_str().to_owned(),
            slug: Some(spec.slug),
            span,
            message: diagnostic.kind.to_string(),
            notes: Vec::new(),
            labels: span
                .into_iter()
                .map(|span| DiagnosticLabel {
                    span,
                    message: "primary".to_owned(),
                })
                .collect(),
        }
    }
}

/// A labeled location in the same or another retained source revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticLabel {
    pub span: FileSpan,
    pub message: String,
}
