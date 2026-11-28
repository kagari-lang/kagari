//! LSP projections over the exact source revisions retained by analysis.

use crate::protocol::source_uri;
use kagari_analyzer::workspace::{ContextAnalysis, EditorWorkspace};
use kagari_common::{cancellation::CancellationToken, span::Span};

use kagari_source::{
    diagnostic::Severity,
    identity::FileId,
    line_index::{Position as SourcePosition, PositionEncoding},
    source::SourceFile,
};
use lsp_types::{Diagnostic, DiagnosticSeverity, Location, NumberOrString, Position, Range};
use std::collections::BTreeMap;

pub(crate) fn definition(
    workspace: &mut EditorWorkspace,
    file: FileId,
    position: Position,
) -> Result<Option<Location>, String> {
    let physical = workspace.sources().snapshot();
    let Some(input) = physical.file(file) else {
        return Ok(None);
    };
    let Some(offset) = input.offset(
        SourcePosition {
            line: position.line as usize,
            character: position.character as usize,
        },
        PositionEncoding::Utf16,
    ) else {
        return Ok(None);
    };
    let contexts = workspace.analyze_files([file], &CancellationToken::default())?;
    let location = ContextAnalysis::common_definition(&contexts, file, offset).and_then(|target| {
        // Bundled core can be a target even though it is not an editable document.
        let source = contexts
            .iter()
            .find_map(|ctx| ctx.snapshot.source(target.file))?;
        Some(Location::new(
            source_uri(source.name())?,
            range(source, source.local_range(target)?)?,
        ))
    });
    Ok(location)
}

pub(crate) fn diagnostics(
    workspace: &mut EditorWorkspace,
    open: impl IntoIterator<Item = FileId>,
) -> Result<BTreeMap<FileId, Vec<Diagnostic>>, String> {
    let mut diagnostics = BTreeMap::new();
    for context in workspace.analyze_files(open, &CancellationToken::default())? {
        for file in &context.files {
            diagnostics.entry(*file).or_insert_with(Vec::new);
        }
        for module in context.snapshot.files() {
            let source = module.source();
            if !context.files.contains(&source.origin_id()) {
                continue;
            }
            let out = diagnostics.entry(source.origin_id()).or_default();
            for diagnostic in module.result().diagnostics() {
                let Some(range) = range(source, diagnostic.span.unwrap_or_default()) else {
                    continue;
                };
                let severity = match diagnostic.severity {
                    Severity::Error => DiagnosticSeverity::ERROR,
                    Severity::Warning => DiagnosticSeverity::WARNING,
                };
                out.push(Diagnostic {
                    range,
                    severity: Some(severity),
                    code: Some(NumberOrString::String(diagnostic.kind.code().into())),
                    source: Some("kagari".into()),
                    message: diagnostic.kind.to_string(),
                    ..Default::default()
                });
            }
        }
    }
    for values in diagnostics.values_mut() {
        values.sort_by(|a, b| {
            let positions = |item: &Diagnostic| {
                (
                    item.range.start.line,
                    item.range.start.character,
                    item.range.end.line,
                    item.range.end.character,
                )
            };
            positions(a)
                .cmp(&positions(b))
                .then_with(|| a.message.cmp(&b.message))
        });
        values.dedup();
    }
    Ok(diagnostics)
}

fn range(source: &SourceFile, span: Span) -> Option<Range> {
    let position = |offset| {
        let location = source.position(offset, PositionEncoding::Utf16)?;
        Some(Position::new(
            location.line.try_into().ok()?,
            location.character.try_into().ok()?,
        ))
    };
    Some(Range::new(position(span.start)?, position(span.end)?))
}
