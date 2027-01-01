//! Human diagnostics project retained byte locations onto terminal cells.

mod cells;
mod excerpt;
mod preview;

use super::{Applicability, DiagnosticRecord, DiagnosticReport, LabelStyle};
use crate::{
    diagnostic::Severity, identity::FileSpan, line_index::PositionEncoding, source::SourceFile,
};
use serde::{Serialize, Serializer};
use std::{
    fmt::{self, Write},
    sync::Arc,
};

/// Default excerpt width when no terminal measurement is available.
pub const DEFAULT_WIDTH: usize = 100;

/// A diagnostic with validated, retained locations for text and structured output.
#[derive(Debug, Serialize)]
pub struct ResolvedDiagnostic {
    pub code: String,
    slug: Option<&'static str>,
    severity: &'static str,
    pub message: String,
    location: Option<Location>,
    labels: Vec<Label>,
    notes: Vec<String>,
    helps: Vec<String>,
    suggestions: Vec<Suggestion>,
}

impl ResolvedDiagnostic {
    /// Resolve every location against its own origin and revision before rendering.
    pub fn resolve<'a>(
        diagnostic: DiagnosticRecord,
        source: impl Fn(FileSpan) -> Option<&'a SourceFile>,
    ) -> Self {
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
                .edits
                .into_iter()
                .map(|edit| {
                    Some(Edit {
                        location: locate(edit.span)?,
                        replacement: edit.replacement,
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
        Self {
            severity: match diagnostic.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            },
            code: diagnostic.code,
            slug: diagnostic.slug,
            message: diagnostic.message,
            location: primary,
            labels,
            notes,
            helps: diagnostic.helps,
            suggestions,
        }
    }

    pub fn severity(&self) -> &'static str {
        self.severity
    }

    /// Normalized path and byte offset, if the primary location was available.
    pub fn primary(&self) -> Option<(&str, usize)> {
        self.location
            .as_ref()
            .map(|site| (site.path.as_str(), site.byte_start))
    }
}

#[derive(Debug, Clone, Serialize)]
struct Location {
    path: String,
    revision: u64,
    byte_start: usize,
    byte_end: usize,
    start: Position,
    end: Position,
    #[serde(skip)]
    source: Arc<SourceFile>,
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

fn location(span: FileSpan, source: &SourceFile) -> Option<Location> {
    if span.file != source.origin_id()
        || span.revision != source.revision()
        || source.span(span.range)? != span
    {
        return None;
    }
    let start = source.position(span.range.start, PositionEncoding::Utf8)?;
    let end = source.position(span.range.end, PositionEncoding::Utf8)?;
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
        source: Arc::new(source.clone_without_copies()),
    })
}

/// Keep externally supplied text on one line and out of terminal control sequences.
pub fn escape(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    escape_into(&mut output, text);
    output
}

fn escape_into(output: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' => {
                let _ = write!(output, "\\x{:02x}", ch as u32);
            }
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{206f}' => output.extend(ch.escape_unicode()),
            _ => output.push(ch),
        }
    }
}

/// Semantic accents. Only a caller-supplied painter can emit terminal styling.
#[derive(Clone, Copy)]
pub enum Style {
    Error,
    Warning,
    Secondary,
    Help,
    Insertion,
    Deletion,
}

/// Append the styled, already escaped text without changing its cell width.
pub type Painter = fn(&mut String, Style, &str);

struct Renderer {
    text: String,
    width: usize,
    paint: Option<Painter>,
}

impl Renderer {
    fn styled(&mut self, style: Style, text: &str) {
        if let Some(paint) = self.paint {
            paint(&mut self.text, style, text);
        } else {
            self.text.push_str(text);
        }
    }

    fn help(&mut self, message: &str) {
        self.text.push_str("\n  = ");
        self.styled(Style::Help, "help");
        let _ = write!(self.text, ": {}", escape(message));
    }
}

impl ResolvedDiagnostic {
    fn style(&self) -> Style {
        if self.severity == "warning" {
            Style::Warning
        } else {
            Style::Error
        }
    }

    fn title(&self, output: &mut Renderer) {
        let tag = format!("{}[{}]", self.severity, escape(&self.code));
        output.styled(self.style(), &tag);
        output.text.push_str(": ");
        escape_into(&mut output.text, &self.message);
    }

    /// Render a single line, including the primary label and an optional context suffix.
    pub fn short(&self, context: &str, paint: Option<Painter>) -> String {
        let mut output = Renderer {
            text: String::new(),
            width: DEFAULT_WIDTH,
            paint,
        };
        if let Some(location) = &self.location {
            let _ = write!(
                output.text,
                "{}:{}:{}: ",
                escape(&location.path),
                location.start.line + 1,
                location.start.column + 1
            );
        }
        self.title(&mut output);
        if let Some(label) = self
            .labels
            .iter()
            .find(|label| label.style == LabelStyle::Primary && !label.message.is_empty())
        {
            output.text.push_str(": ");
            escape_into(&mut output.text, &label.message);
        }
        escape_into(&mut output.text, context);
        output.text
    }

    /// Render excerpts and complete edit groups. The context suffix is escaped like the title.
    pub fn render(&self, width: usize, context: &str, paint: Option<Painter>) -> String {
        let mut output = Renderer {
            text: String::new(),
            width,
            paint,
        };
        self.title(&mut output);
        escape_into(&mut output.text, context);
        output.excerpts(self);
        for label in &self.labels {
            if label.location.is_none() && !label.message.is_empty() {
                let _ = write!(
                    output.text,
                    "\n  = {} (location unavailable)",
                    escape(&label.message)
                );
            }
        }
        for note in &self.notes {
            let _ = write!(output.text, "\n  = {}", escape(note));
        }
        for help in &self.helps {
            output.help(help);
        }
        for suggestion in &self.suggestions {
            output.help(&suggestion.message);
            if suggestion.edits.len() > 1 {
                let _ = write!(output.text, " ({} edits together)", suggestion.edits.len());
            }
            for edit in &suggestion.edits {
                output.preview(edit);
            }
        }
        output.text
    }
}

/// Plain text in producer order, using only this report's captured revisions.
impl fmt::Display for DiagnosticReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, record) in self.records().iter().enumerate() {
            if index != 0 {
                f.write_str("\n")?;
            }
            let resolved = ResolvedDiagnostic::resolve(record.clone(), |span| self.source(span));
            f.write_str(&resolved.render(DEFAULT_WIDTH, "", None))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
