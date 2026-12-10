//! LSP projections over the exact source revisions retained by analysis.

use crate::protocol::source_uri;
use kagari_analyzer::AnalyzerQueries;
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::db::ProjectView;
use kagari_source::{
    diagnostic::{Diagnostic as SourceDiagnostic, Severity},
    identity::FileSpan,
    line_index::{Position as SourcePosition, PositionEncoding},
    presentation::DiagnosticRecord,
    source::SourceFile,
};
use lsp_types::{Diagnostic, DiagnosticSeverity, Location, NumberOrString, Position, Range};
use std::sync::Arc;

/// Project a physical cursor through its owning contexts at the retained revision.
pub(crate) fn definition(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
) -> Result<Option<Location>, String> {
    cancel.check().map_err(|_| "definition cancelled")?;
    let Some(offset) = offset(input, position) else {
        return Ok(None);
    };
    let target = common_definition(input, views, offset, cancel)?;
    let location = target.and_then(|target| {
        // Bundled core and copied authored sources can be non-editable targets.
        views.iter().find_map(|view| {
            let source = view.source(target.file)?;
            Some(Location::new(
                source_uri(source.name())?,
                range(source, source.local_range(target)?)?,
            ))
        })
    });
    cancel.check().map_err(|_| "definition cancelled")?;
    Ok(location)
}

// Like the workspace library's context agreement, compare physical spans (including
// revisions), not logical declaration identities or the first available answer.
fn common_definition(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<FileSpan>, String> {
    let mut agreed = None;
    for view in views {
        cancel.check().map_err(|_| "definition cancelled")?;
        let Some(file) = view.physical_sources().file(input.id()) else {
            continue;
        };
        if file.revision() != input.revision() {
            return Err("definition input revision does not match its semantic view".into());
        }
        let target = view
            .queries()
            .definition_at(input.id(), offset, cancel)
            .map_err(|error| error.to_string())?
            .and_then(|declaration| declaration.source_location());
        let Some(target) = target else {
            return Ok(None);
        };
        if agreed.is_some_and(|previous| previous != target) {
            return Ok(None);
        }
        agreed = Some(target);
    }
    Ok(agreed)
}

pub(crate) fn diagnostic(source: &SourceFile, record: SourceDiagnostic) -> Option<Diagnostic> {
    let severity = match record.severity {
        Severity::Error => DiagnosticSeverity::ERROR,
        Severity::Warning => DiagnosticSeverity::WARNING,
    };
    Some(Diagnostic {
        range: range(source, record.span.unwrap_or_default())?,
        severity: Some(severity),
        code: Some(NumberOrString::String(record.kind.code().into())),
        source: Some("kagari".into()),
        message: record.kind.to_string(),
        ..Default::default()
    })
}

pub(crate) fn lint_diagnostic(source: &SourceFile, record: DiagnosticRecord) -> Option<Diagnostic> {
    let span = record.span?;
    if span.file != source.id() || span.revision != source.revision() {
        return None;
    }
    Some(Diagnostic {
        range: range(source, span.range)?,
        severity: Some(match record.severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
        }),
        code: Some(NumberOrString::String(record.code)),
        source: Some("kagari-lint".into()),
        message: record.message,
        ..Default::default()
    })
}

pub(crate) fn offset(source: &SourceFile, position: Position) -> Option<usize> {
    source.offset(
        SourcePosition {
            line: position.line.try_into().ok()?,
            character: position.character.try_into().ok()?,
        },
        PositionEncoding::Utf16,
    )
}

pub(crate) fn range(source: &SourceFile, span: Span) -> Option<Range> {
    let position = |offset| {
        let location = source.position(offset, PositionEncoding::Utf16)?;
        Some(Position::new(
            location.line.try_into().ok()?,
            location.character.try_into().ok()?,
        ))
    };
    Some(Range::new(position(span.start)?, position(span.end)?))
}
