//! Terminal and JSON rendering use only presentation records and retained text.

use crate::{CliError, explain};
use clap::ValueEnum;
use kagari_source::{
    diagnostic::Severity,
    identity::FileSpan,
    line_index::PositionEncoding,
    presentation::{Applicability, DiagnosticRecord, LabelStyle},
    source::SourceFile,
};
use serde::{Serialize, Serializer};
use serde_json::to_writer;
use std::{
    fmt::Write as _,
    io::{self, Write},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum MessageFormat {
    #[default]
    Human,
    Json,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Location {
    path: String,
    revision: u64,
    byte_start: usize,
    byte_end: usize,
    start: Position,
    end: Position,
    #[serde(skip)]
    excerpt: String,
}

#[derive(Debug, Clone, Serialize)]
struct Position {
    line: usize,
    column: usize,
}

#[derive(Debug, Serialize)]
struct Label {
    location: Option<Location>,
    #[serde(serialize_with = "label_style")]
    style: LabelStyle,
    message: String,
}

fn label_style<S: Serializer>(style: &LabelStyle, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(match style {
        LabelStyle::Primary => "primary",
        LabelStyle::Secondary => "secondary",
    })
}

#[derive(Debug, Serialize)]
struct Edit {
    location: Location,
    replacement: String,
}

#[derive(Debug, Serialize)]
struct Suggestion {
    message: String,
    applicability: &'static str,
    edits: Vec<Edit>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Record {
    #[serde(rename = "type")]
    kind: &'static str,
    context: String,
    code: String,
    slug: Option<&'static str>,
    severity: &'static str,
    message: String,
    location: Option<Location>,
    labels: Vec<Label>,
    notes: Vec<String>,
    helps: Vec<String>,
    suggestions: Vec<Suggestion>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Summary {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'static str,
    pub succeeded: usize,
    pub failed: usize,
    pub incomplete: usize,
    errors: usize,
    warnings: usize,
    pub exit_code: u8,
}

impl Summary {
    fn observe(&mut self, severity: Severity) -> &'static str {
        match severity {
            Severity::Error => {
                self.errors += 1;
                "error"
            }
            Severity::Warning => {
                self.warnings += 1;
                "warning"
            }
        }
    }
}

pub(crate) struct Report {
    records: Vec<Record>,
    pub summary: Summary,
}

impl Report {
    pub fn new(command: &'static str) -> Self {
        Self {
            records: Vec::new(),
            summary: Summary {
                kind: "summary",
                command,
                succeeded: 0,
                failed: 0,
                incomplete: 0,
                errors: 0,
                warnings: 0,
                exit_code: 0,
            },
        }
    }

    pub fn source_diagnostic(
        &mut self,
        context: &str,
        diagnostic: DiagnosticRecord,
        source: &SourceFile,
    ) {
        self.diagnostic(context, diagnostic, |_| Some(source));
    }

    pub fn diagnostic<'a>(
        &mut self,
        context: &str,
        diagnostic: DiagnosticRecord,
        source: impl Fn(FileSpan) -> Option<&'a SourceFile>,
    ) {
        let locate = |span| source(span).and_then(|source| location(span, source));
        let primary = diagnostic.span.and_then(locate);
        let mut unavailable = diagnostic.span.is_some() && primary.is_none();
        let labels = diagnostic
            .labels
            .into_iter()
            .map(|label| {
                let location = match label.style {
                    LabelStyle::Primary if Some(label.span) == diagnostic.span => primary.clone(),
                    LabelStyle::Primary => None,
                    LabelStyle::Secondary => locate(label.span),
                };
                unavailable |= location.is_none();
                Label {
                    location,
                    style: label.style,
                    message: label.message,
                }
            })
            .collect();
        let mut notes = diagnostic.notes;
        if unavailable {
            notes.push("source location unavailable: retained source identity, revision or range does not match".into());
        }
        let mut suggestions = Vec::new();
        for suggestion in diagnostic.suggestions {
            // A replacement in one document may depend on every other edit.
            let edits = suggestion
                .edits()
                .iter()
                .map(|edit| {
                    Some(Edit {
                        location: locate(edit.span)?,
                        replacement: edit.replacement.clone(),
                    })
                })
                .collect::<Option<Vec<_>>>();
            let Some(edits) = edits else {
                notes.push(format!(
                    "omitted suggestion `{}` because an edit location is unavailable",
                    suggestion.message
                ));
                continue;
            };
            suggestions.push(Suggestion {
                message: suggestion.message,
                applicability: match suggestion.applicability {
                    Applicability::MachineApplicable => "machine_applicable",
                    Applicability::MaybeIncorrect => "maybe_incorrect",
                    Applicability::HasPlaceholders => "has_placeholders",
                    Applicability::Unspecified => "unspecified",
                },
                edits,
            });
        }
        self.records.push(Record {
            kind: "diagnostic",
            context: context.into(),
            code: diagnostic.code,
            slug: diagnostic.slug,
            severity: self.summary.observe(diagnostic.severity),
            message: diagnostic.message,
            location: primary,
            labels,
            notes,
            helps: diagnostic.helps,
            suggestions,
        });
    }

    pub fn operational(&mut self, context: &str, code: &str, message: impl Into<String>) {
        self.records.push(Record {
            kind: "diagnostic",
            context: context.into(),
            code: code.into(),
            slug: None,
            severity: self.summary.observe(Severity::Error),
            message: message.into(),
            location: None,
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
            suggestions: Vec::new(),
        });
    }

    pub fn finish(mut self, format: MessageFormat) -> Result<(), CliError> {
        if self.summary.exit_code == 0 && (self.summary.failed > 0 || self.summary.incomplete > 0) {
            self.summary.exit_code = 1;
        }
        self.records.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
        let hint = match format {
            MessageFormat::Human => {
                explain::hint(self.records.iter().map(|record| record.code.as_str()))
            }
            MessageFormat::Json => String::new(),
        };
        let write = || -> io::Result<()> {
            match format {
                MessageFormat::Json => {
                    let stdout = io::stdout();
                    let mut output = stdout.lock();
                    for record in &self.records {
                        to_writer(&mut output, record)?;
                        writeln!(output)?;
                    }
                    to_writer(&mut output, &self.summary)?;
                    writeln!(output)
                }
                MessageFormat::Human => {
                    let stderr = io::stderr();
                    let mut output = stderr.lock();
                    for record in &self.records {
                        writeln!(output, "{}", human(record))?;
                    }
                    if self.summary.command != "fmt" {
                        let errors = self.summary.errors;
                        let warnings = self.summary.warnings;
                        writeln!(
                            output,
                            "{errors} error{}, {warnings} warning{}",
                            if errors == 1 { "" } else { "s" },
                            if warnings == 1 { "" } else { "s" },
                        )?;
                    }
                    let suffix = if self.summary.exit_code == 0 {
                        hint.as_str()
                    } else {
                        ""
                    };
                    writeln!(
                        output,
                        "{}: {} succeeded, {} failed, {} incomplete{suffix}",
                        self.summary.command,
                        self.summary.succeeded,
                        self.summary.failed,
                        self.summary.incomplete
                    )
                }
            }
        };
        write().map_err(|error| CliError::message(1, error.to_string()))?;
        if self.summary.exit_code == 0 {
            Ok(())
        } else {
            let mut message = self
                .records
                .first()
                .map(|record| format!("diagnostics emitted: {}", record.message))
                .unwrap_or_else(|| "diagnostics emitted".into());
            message.push_str(&hint);
            Err(CliError::message(self.summary.exit_code, message))
        }
    }
}

fn sort_key(record: &Record) -> (&str, usize, &str, &str, &str, &str) {
    let (path, offset) = record
        .location
        .as_ref()
        .map(|location| (location.path.as_str(), location.byte_start))
        .unwrap_or(("", 0));
    (
        path,
        offset,
        record.severity,
        &record.code,
        &record.context,
        &record.message,
    )
}

fn location(span: FileSpan, source: &SourceFile) -> Option<Location> {
    if span.file != source.origin_id()
        || span.revision != source.revision()
        || source.span(span.range)? != span
    {
        return None;
    }
    let start = source.position(span.range.start, PositionEncoding::Utf8)?;
    let end = source.position(span.range.end, PositionEncoding::Utf8)?;
    let line = source.text().lines().nth(start.line).unwrap_or("");
    Some(Location {
        path: source.name().replace('\\', "/"),
        revision: span.revision.0,
        byte_start: span.range.start,
        byte_end: span.range.end,
        start: Position {
            line: start.line,
            column: start.character,
        },
        end: Position {
            line: end.line,
            column: end.character,
        },
        excerpt: line.into(),
    })
}

fn human(record: &Record) -> String {
    let mut text = format!("{}[{}]: {}", record.severity, record.code, record.message);
    if !record.context.is_empty() {
        let _ = write!(text, " ({})", record.context);
    }
    if let Some(location) = &record.location {
        let message = record
            .labels
            .iter()
            .find(|label| label.style == LabelStyle::Primary && label.location.is_some())
            .map_or("", |label| label.message.as_str());
        render_location(&mut text, location, '^', message);
    }
    for label in &record.labels {
        if let Some(location) = &label.location {
            if label.style == LabelStyle::Secondary {
                render_location(&mut text, location, '-', &label.message);
            }
        } else if !label.message.is_empty() {
            let _ = write!(text, "\n  = {} (location unavailable)", label.message);
        }
    }
    for note in &record.notes {
        let _ = write!(text, "\n  = {note}");
    }
    for help in record.helps.iter().chain(
        record
            .suggestions
            .iter()
            .map(|suggestion| &suggestion.message),
    ) {
        let _ = write!(text, "\n  = help: {help}");
    }
    text
}

fn render_location(text: &mut String, location: &Location, marker: char, label: &str) {
    let mut column = 0;
    let mut expanded = String::new();
    let mut caret = 0;
    for (offset, ch) in location.excerpt.char_indices() {
        if offset < location.start.column {
            caret = column + if ch == '\t' { 4 - column % 4 } else { 1 };
        }
        if ch == '\t' {
            let spaces = 4 - column % 4;
            expanded.push_str(&" ".repeat(spaces));
            column += spaces;
        } else {
            expanded.push(ch);
            column += 1;
        }
    }
    let _ = write!(
        text,
        "\n  --> {}:{}:{}\n   | {expanded}\n   | {}{marker}",
        location.path,
        location.start.line + 1,
        location.start.column + 1,
        " ".repeat(caret)
    );
    if !label.is_empty() {
        let _ = write!(text, " {label}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::span::Span;
    use kagari_source::{
        diagnostic::{Diagnostic, DiagnosticKind},
        presentation::{
            DiagnosticLabel, DiagnosticReport, Suggestion as SourceSuggestion, TextEdit,
        },
    };
    use serde_json::json;

    #[test]
    fn rendering_uses_retained_revision_without_hir_or_process_ids() {
        let source = SourceFile::new("unicode.kgr", "// π\r\n\tbroken\n");
        let diagnostic =
            Diagnostic::error(DiagnosticKind::UnexpectedToken).with_span(Span::new(8, 14));
        let mut record = DiagnosticRecord::from_diagnostic(&diagnostic, &source);
        let mut report = Report::new("check");
        report.source_diagnostic("app", record.clone(), &source);
        let json = serde_json::to_value(&report.records[0]).unwrap();
        assert_eq!(json["location"]["start"]["line"], 1);
        assert_eq!(json["location"]["start"]["column"], 1);
        assert!(json["location"].get("file").is_none());
        assert!(human(&report.records[0]).contains("    broken"));
        let mut details = record.clone();
        record.span.as_mut().unwrap().revision.0 += 1;
        record.labels.clear();
        report.source_diagnostic("app", record, &source);
        assert!(report.records[1].location.is_none());
        assert!(!report.records[1].notes.is_empty());
        assert!(!human(&report.records[1]).contains("broken"));
        assert_eq!(
            human(&report.records[0]),
            include_str!("../tests/fixtures/report/valid.human")
        );
        assert_eq!(
            serde_json::to_string(&report.records[0]).unwrap(),
            include_str!("../tests/fixtures/report/valid.json")
        );
        assert_eq!(
            human(&report.records[1]),
            include_str!("../tests/fixtures/report/unavailable.human")
        );
        assert_eq!(
            serde_json::to_string(&report.records[1]).unwrap(),
            include_str!("../tests/fixtures/report/unavailable.json")
        );

        let other = SourceFile::new("other.kgr", "value");
        let secondary = other.span(Span::new(0, 5)).unwrap();
        details.labels[0].message = "unknown name".into();
        details.labels.push(DiagnosticLabel {
            style: LabelStyle::Secondary,
            span: secondary,
            message: "primary".into(),
        });
        details.helps.push("check both names".into());
        let rename = |second| {
            vec![
                TextEdit {
                    span: details.span.unwrap(),
                    replacement: "item".into(),
                },
                TextEdit {
                    span: second,
                    replacement: "item".into(),
                },
            ]
        };
        let mut stale = secondary;
        stale.revision.0 += 1;
        details.suggestions = vec![
            SourceSuggestion::new(
                "stale rename".into(),
                rename(stale),
                Applicability::MachineApplicable,
            )
            .unwrap(),
            SourceSuggestion::new(
                "rename both".into(),
                rename(secondary),
                Applicability::MaybeIncorrect,
            )
            .unwrap(),
        ];
        let retained = DiagnosticReport::capture(vec![details], |id| {
            [&source, &other]
                .into_iter()
                .find(|file| file.origin_id() == id)
        });
        report.diagnostic("app", retained.records()[0].clone(), |span| {
            retained.source(span)
        });
        let rendered = &report.records[2];
        let json = serde_json::to_value(rendered).unwrap();
        let related = &json["labels"][1];
        assert_eq!(related["style"], "secondary");
        assert_eq!(related["location"]["path"], "other.kgr");
        assert_eq!(json["helps"], json!(["check both names"]));
        assert_eq!(
            json["suggestions"],
            json!([{
                "message": "rename both",
                "applicability": "maybe_incorrect",
                "edits": [
                    {"location": json["location"], "replacement": "item"},
                    {"location": related["location"], "replacement": "item"}
                ]
            }])
        );
        assert!(json["notes"][0].as_str().unwrap().contains("stale rename"));
        let text = human(rendered);
        assert_eq!(text.matches("--> unicode.kgr:").count(), 1);
        assert!(text.contains("^ unknown name"));
        assert!(text.contains("- primary"));
        assert!(text.contains("help: check both names"));
        assert!(text.contains("help: rename both"));
        assert!(!text.contains("help: stale rename"));
    }
}
