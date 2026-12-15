//! Project detached diagnostics into the editor's UTF-16 documents.

use super::range;
use crate::protocol::source_uri;
use kagari_source::{
    diagnostic::Severity,
    identity::{FileId, FileSpan},
    presentation::{Applicability, DiagnosticRecord, LabelStyle},
    source::SourceFile,
};
use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Range,
};
use std::fmt::Write;

fn authored_range(source: &SourceFile, span: FileSpan) -> Option<Range> {
    if source.id() != span.file || source.revision() != span.revision {
        return None;
    }
    range(source, source.local_range(span)?)
}

/// A publication needs a real primary location. Unavailable secondary locations
/// still contribute text, without assigning them to the current document.
pub(crate) fn project<'a>(
    input: &SourceFile,
    producer: &str,
    record: DiagnosticRecord,
    source: impl Fn(FileId) -> Option<&'a SourceFile>,
) -> Option<Diagnostic> {
    let primary = record.span?;
    let range = authored_range(input, primary)?;
    let mut message = record.message;
    let mut related = Vec::new();
    for label in record.labels {
        if label.style == LabelStyle::Primary && label.span == primary {
            if !label.message.is_empty() {
                let _ = write!(message, "\n{}", label.message);
            }
        } else if label.style == LabelStyle::Secondary
            && let Some(document) = source(label.span.file)
            && let Some(span) = authored_range(document, label.span)
            && let Some(uri) = source_uri(document.name())
        {
            related.push(DiagnosticRelatedInformation {
                location: Location::new(uri, span),
                message: label.message,
            });
        } else if !label.message.is_empty() {
            let _ = write!(message, "\n{} (location unavailable)", label.message);
        }
    }
    for note in record.notes {
        let _ = write!(message, "\nnote: {note}");
    }
    for help in record.helps {
        let _ = write!(message, "\nhelp: {help}");
    }
    // These hints remain readable without versioned workspace-edit support.
    // A code action independently obtains and validates the current plans.
    for suggestion in record.suggestions {
        let _ = write!(message, "\nhelp: {}", suggestion.message);
        let kind = match suggestion.applicability {
            Applicability::HasPlaceholders => "template",
            Applicability::MaybeIncorrect => "candidate",
            Applicability::MachineApplicable | Applicability::Unspecified => "replacement",
        };
        for edit in suggestion.edits() {
            if edit.replacement.is_empty() {
                message.push_str(" (delete)");
            } else {
                let _ = write!(message, " ({kind}: `{}`)", edit.replacement);
            }
        }
    }
    Some(Diagnostic {
        range,
        severity: Some(match record.severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
        }),
        code: Some(NumberOrString::String(record.code)),
        source: Some(producer.into()),
        message,
        related_information: (!related.is_empty()).then_some(related),
        ..Diagnostic::default()
    })
}

#[cfg(test)]
mod tests {
    use super::project;
    use kagari_base::span::Span;
    use kagari_source::{
        diagnostic::{Diagnostic, DiagnosticKind},
        presentation::{DiagnosticLabel, DiagnosticRecord, LabelStyle},
        source::SourceFile,
    };
    use lsp_types::{Position, Range};

    #[test]
    fn invalid_spans_never_claim_the_start_of_the_current_document() {
        let input = SourceFile::new("untitled:input.kgr", "中?");
        let other = SourceFile::new("untitled:other.kgr", "😀value");
        let diagnostic = Diagnostic::error(DiagnosticKind::UnexpectedToken);
        let publish = |record| project(&input, "kagari", record, |_| Some(&other));
        assert!(publish(DiagnosticRecord::from_diagnostic(&diagnostic, &input)).is_none());
        let mut record =
            DiagnosticRecord::from_diagnostic(&diagnostic.with_span(Span::new(3, 4)), &input);
        record.labels.push(DiagnosticLabel {
            span: other.span(Span::new(4, 9)).unwrap(),
            style: LabelStyle::Secondary,
            message: "declared here".into(),
        });
        let valid = publish(record.clone()).unwrap();
        assert_eq!(
            valid.range,
            Range::new(Position::new(0, 1), Position::new(0, 2))
        );
        let related = valid.related_information.unwrap();
        assert_eq!(related[0].location.uri.as_str(), other.name());
        assert_eq!(
            related[0].location.range,
            Range::new(Position::new(0, 2), Position::new(0, 7))
        );
        record.labels[1].span.revision.0 += 1;
        let stale = publish(record.clone()).unwrap();
        assert!(stale.related_information.is_none());
        assert!(
            stale
                .message
                .contains("declared here (location unavailable)")
        );
        record.span.as_mut().unwrap().range.start = 1;
        assert!(publish(record).is_none());
    }
}
