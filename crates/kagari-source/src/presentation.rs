//! Source diagnostics, independent of semantic analysis and runtime.

#[cfg(feature = "presentation")]
pub mod render;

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

    /// A producer omitted diagnostics. The number omitted is unknown.
    pub fn is_truncated(&self) -> bool {
        self.records().iter().any(|record| record.truncated)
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
    /// This record announces that the producer stopped collecting findings.
    pub truncated: bool,
    pub span: Option<FileSpan>,
    pub message: String,
    pub notes: Vec<String>,
    pub labels: Vec<DiagnosticLabel>,
    pub helps: Vec<String>,
    pub suggestions: Vec<Suggestion>,
}

impl DiagnosticRecord {
    fn locations(&self) -> impl Iterator<Item = FileSpan> + '_ {
        self.span
            .into_iter()
            .chain(self.labels.iter().map(|label| label.span))
            .chain(
                self.suggestions
                    .iter()
                    .flat_map(Suggestion::edits)
                    .map(|edit| edit.span),
            )
    }

    /// Binds a language diagnostic to the captured source that produced its ranges.
    /// Invalid ranges become spanless; consumers must still validate identity and
    /// revision before looking up excerpts in another retained source collection.
    pub fn from_diagnostic(diagnostic: &Diagnostic, source: &SourceFile) -> Self {
        let span = diagnostic.span.and_then(|span| source.span(span));
        Self::bind(diagnostic, span)
    }

    /// Preserve a typed cause from a stage without a verifiable source origin.
    pub fn without_source(diagnostic: &Diagnostic) -> Self {
        Self::bind(diagnostic, None)
    }

    fn bind(diagnostic: &Diagnostic, span: Option<FileSpan>) -> Self {
        let spec = diagnostic.kind.spec();
        let mut notes = Vec::new();
        if diagnostic.span.is_some() && span.is_none() {
            notes.push("the original source location is unavailable".into());
        }
        Self {
            severity: diagnostic.severity,
            code: spec.code.as_str().to_owned(),
            slug: Some(spec.slug),
            truncated: diagnostic.is_truncation(),
            span,
            message: diagnostic.kind.to_string(),
            notes,
            helps: Vec::new(),
            suggestions: Vec::new(),
            labels: span
                .into_iter()
                .map(|span| DiagnosticLabel {
                    span,
                    style: LabelStyle::Primary,
                    message: String::new(),
                })
                .collect(),
        }
    }
}

/// A labeled location in the same or another retained source revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticLabel {
    pub span: FileSpan,
    pub style: LabelStyle,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelStyle {
    Primary,
    Secondary,
}

/// Presentation rights for a source in the current analysis environment.
/// A generated signature can explain a requirement but has no authored site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSource {
    Editable,
    ReadOnly,
    Generated,
}

/// The producer's confidence in a proposed change. Consumers must still
/// validate the current document versions and editing rights before applying it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applicability {
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
    Unspecified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub span: FileSpan,
    pub replacement: String,
}

/// One alternative. Apply every edit in this group together or none of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub message: String,
    pub applicability: Applicability,
    edits: Vec<TextEdit>,
}

impl Suggestion {
    /// Keep producer order. Reject empty, reversed, mixed-revision or
    /// overlapping edits and ambiguous insertions at the same start.
    /// Text bounds and UTF-8 boundaries require the target snapshot.
    pub fn new(
        message: String,
        edits: Vec<TextEdit>,
        applicability: Applicability,
    ) -> Option<Self> {
        if edits.is_empty() {
            return None;
        }
        let mut spans = edits.iter().map(|edit| edit.span).collect::<Vec<_>>();
        spans.sort_unstable_by_key(|span| (span.file, span.range.start));
        if spans.iter().any(|span| span.range.start > span.range.end)
            || spans.windows(2).any(|pair| {
                let (left, right) = (pair[0], pair[1]);
                left.file == right.file
                    && (left.revision != right.revision
                        || left.range.end > right.range.start
                        || left.range.start == right.range.start)
            })
        {
            return None;
        }
        Some(Self {
            message,
            applicability,
            edits,
        })
    }

    /// The nonempty group of edits in authored order.
    pub fn edits(&self) -> &[TextEdit] {
        &self.edits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Revision;
    use kagari_base::span::Span;

    #[test]
    fn suggestion_edits_keep_producer_order_and_require_unambiguous_ranges() {
        let file = FileId::fresh();
        let edit = |start, end| TextEdit {
            span: FileSpan {
                file,
                revision: Revision(1),
                range: Span { start, end },
            },
            replacement: "x".into(),
        };
        let group =
            |edits| Suggestion::new("replace".into(), edits, Applicability::MachineApplicable);
        let mut stale = edit(3, 4);
        stale.span.revision = Revision(2);
        for invalid in [
            vec![],
            vec![edit(4, 2)],
            vec![edit(2, 4), edit(0, 3)],
            vec![edit(1, 1), edit(1, 1)],
            vec![edit(1, 3), edit(1, 1)],
            vec![edit(1, 2), stale],
        ] {
            assert!(group(invalid).is_none());
        }
        let ordered = vec![edit(2, 4), edit(0, 2), edit(4, 4)];
        assert_eq!(group(ordered.clone()).unwrap().edits(), ordered);
    }
}
