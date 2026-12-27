//! Terminal and JSON rendering use only presentation records and retained text.

pub(crate) mod cases;
mod human;
pub(crate) mod product;
pub(crate) mod terminal;

use self::{product::Product, terminal::Terminal};

use crate::{
    CliError,
    args::OutputOptions,
    explain,
    progress::{Request, write_error},
};
use clap::ValueEnum;
use kagari_source::{
    diagnostic::Severity,
    identity::FileSpan,
    line_index::PositionEncoding,
    presentation::{Applicability, DiagnosticRecord, DiagnosticReport, LabelStyle},
    source::SourceFile,
};
use serde::{Serialize, Serializer};
use serde_json::to_writer;
use std::{
    collections::BTreeMap,
    io::{self, IsTerminal, Write},
    path::Path,
    sync::Arc,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum MessageFormat {
    #[default]
    Human,
    Short,
    Json,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum Color {
    #[default]
    Auto,
    Always,
    Never,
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

#[derive(Debug, Serialize)]
pub(crate) struct Record {
    #[serde(skip)]
    limited: bool,
    #[serde(rename = "type")]
    kind: &'static str,
    context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<&'static str>,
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
    errors_by_code: BTreeMap<String, usize>,
    warnings_by_code: BTreeMap<String, usize>,
    truncated: bool,
    pub exit_code: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cases: Option<cases::Counts>,
}

impl Summary {
    fn observe(&mut self, severity: Severity, code: &str) -> &'static str {
        let (name, total, counts) = match severity {
            Severity::Error => ("error", &mut self.errors, &mut self.errors_by_code),
            Severity::Warning => ("warning", &mut self.warnings, &mut self.warnings_by_code),
        };
        *total += 1;
        *counts.entry(code.to_owned()).or_default() += 1;
        name
    }

    fn write_counts(&self, output: &mut dyn Write, omitted: usize) -> io::Result<()> {
        for (name, count, by_code) in [
            ("Errors", self.errors, &self.errors_by_code),
            ("Warnings", self.warnings, &self.warnings_by_code),
        ] {
            if count > 1 || (count > 0 && (self.truncated || omitted > 0)) {
                let mut codes: Vec<_> = by_code.iter().collect();
                codes.sort_by(|(_, a), (_, b)| b.cmp(a));
                write!(output, "{name} by code: ")?;
                for (index, (code, count)) in codes.into_iter().enumerate() {
                    if index > 0 {
                        write!(output, ", ")?;
                    }
                    write!(output, "{} ({count})", human::escape(code))?;
                }
                writeln!(output)?;
            }
        }
        writeln!(
            output,
            "{} error{}, {} warning{}",
            self.errors,
            if self.errors == 1 { "" } else { "s" },
            self.warnings,
            if self.warnings == 1 { "" } else { "s" }
        )
    }
}

/// This budget applies after sorting. It spans all live batches in one request.
#[derive(Default)]
struct DisplayBudget {
    shown: usize,
    omitted: usize,
}

impl DisplayBudget {
    fn admit(&mut self, record: &Record, limit: usize) -> bool {
        if !record.limited || limit == 0 {
            return true;
        }
        if self.shown < limit {
            self.shown += 1;
            true
        } else {
            self.omitted += 1;
            false
        }
    }
}

pub(crate) struct Report {
    records: Vec<Record>,
    flushed: usize,
    budget: DisplayBudget,
    pub products: Vec<Product>,
    pub summary: Summary,
}

impl Report {
    pub fn new(command: &'static str) -> Self {
        Self {
            records: Vec::new(),
            flushed: 0,
            budget: DisplayBudget::default(),
            products: Vec::new(),
            summary: Summary {
                kind: "summary",
                command,
                succeeded: 0,
                failed: 0,
                incomplete: 0,
                errors: 0,
                warnings: 0,
                errors_by_code: BTreeMap::new(),
                warnings_by_code: BTreeMap::new(),
                truncated: false,
                exit_code: 0,
                cases: None,
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn has_diagnostic(&self, code: &str, text: &str) -> bool {
        self.records
            .iter()
            .any(|record| record.code == code && record.message.contains(text))
    }

    pub fn extend(&mut self, context: &str, report: &DiagnosticReport) {
        for record in report.records() {
            self.diagnostic(context, record.clone(), |span| report.source(span));
        }
    }

    /// Tag only the diagnostics emitted by this variant, including acquisition errors.
    pub fn variant<T>(
        &mut self,
        mode: Option<&'static str>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let first = self.records.len();
        let result = run(self);
        if mode.is_some() {
            for record in &mut self.records[first..] {
                record.mode = mode;
            }
        }
        result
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
        self.summary.truncated |= diagnostic.truncated;
        self.records.push(Record {
            limited: diagnostic.severity == Severity::Error && !diagnostic.truncated,
            severity: self.summary.observe(diagnostic.severity, &diagnostic.code),
            kind: "diagnostic",
            context: context.into(),
            mode: None,
            code: diagnostic.code,
            slug: diagnostic.slug,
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
            mode: None,
            code: code.into(),
            slug: None,
            limited: false,
            severity: self.summary.observe(Severity::Error, code),
            message: message.into(),
            location: None,
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
            suggestions: Vec::new(),
        });
    }

    pub fn request_error(&mut self, error: CliError) {
        self.summary.incomplete += 1;
        self.summary.exit_code = error.exit_code();
        if let CliError::Source(diagnostics) = error {
            self.extend("", &diagnostics);
            return;
        }
        self.operational(
            "",
            if error.exit_code() == 2 {
                "KG_CONFIG"
            } else {
                "KG_INPUT"
            },
            error.to_string(),
        );
    }

    /// Products already committed survive a later error, e.g. a failed export.
    pub fn published(&mut self, product: Product, export: Result<(), CliError>) {
        if let Err(error) = export {
            self.summary.failed += 1;
            self.summary.exit_code = error.exit_code();
            self.operational(&product.name, "KG_OUTPUT", error.to_string());
        } else {
            self.summary.succeeded += 1;
        }
        self.products.push(product);
    }

    pub fn built(&mut self, context: &str, result: Result<(), CliError>) {
        if let Err(error) = result {
            self.summary.failed += 1;
            self.summary.exit_code = error.exit_code();
            if let CliError::Source(diagnostics) = error {
                self.extend(context, &diagnostics);
            } else {
                self.operational(context, "KG_BUILD", error.to_string());
            }
        } else {
            self.summary.succeeded += 1;
        }
    }

    /// The selection loop calls this only for the next contiguous completed root.
    pub fn flush_root(&mut self, request: &Request, more: bool) {
        if request.shell.enabled() && self.flushed != self.records.len() {
            self.sort_pending();
            match request.shell.batch(more, |output, screen| {
                self.write_records(output, screen, request.options)
            }) {
                Ok(()) => self.flushed = self.records.len(),
                Err(error) => request.output_failed(error),
            }
        }
    }

    fn sort_pending(&mut self) {
        self.records[self.flushed..].sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    }

    pub fn complete(mut self, request: &Request) -> Result<(), CliError> {
        request.finish()?;
        if self.summary.exit_code == 0 && (self.summary.failed > 0 || self.summary.incomplete > 0) {
            self.summary.exit_code = 1;
        }
        self.sort_pending();
        self.products
            .sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
        match request.options.message_format {
            MessageFormat::Json => self.write_json(io::stdout().lock()),
            MessageFormat::Human | MessageFormat::Short => {
                self.write_terminal(request, self.summary.cases.is_none())
                    .map_err(write_error)?;
                if let Some(cases) = &self.summary.cases {
                    cases.summary()
                } else {
                    Ok(())
                }
            }
        }
        .map_err(write_error)?;
        match self.summary.exit_code {
            0 => Ok(()),
            status => Err(CliError::Reported(status)),
        }
    }

    pub fn write_source_failure(
        context: &str,
        diagnostics: &DiagnosticReport,
        request: &Request,
    ) -> io::Result<()> {
        let mut report = Self::new("compile");
        report.extend(context, diagnostics);
        report.sort_pending();
        report.write_terminal(request, false)
    }

    fn write_json(&self, mut output: impl Write) -> io::Result<()> {
        for record in &self.records {
            to_writer(&mut output, record)?;
            writeln!(output)?;
        }
        for product in &self.products {
            product.write_json(&mut output)?;
        }
        to_writer(&mut output, &self.summary)?;
        writeln!(output)?;
        output.flush()
    }

    fn write_records(
        &mut self,
        output: &mut dyn Write,
        screen: Terminal,
        options: OutputOptions,
    ) -> io::Result<()> {
        let limit = if self.summary.command == "fmt" {
            0
        } else {
            options.error_limit.unwrap_or(30)
        };
        for record in &self.records[self.flushed..] {
            if !self.budget.admit(record, limit) {
                continue;
            }
            let line = match options.message_format {
                MessageFormat::Short => short(record, screen.color),
                MessageFormat::Human => human::render(record, screen.width, screen.color),
                MessageFormat::Json => unreachable!("JSON always goes to stdout"),
            };
            writeln!(output, "{line}")?;
        }
        Ok(())
    }

    fn write_terminal(&mut self, request: &Request, show_summary: bool) -> io::Result<()> {
        let concise = show_summary && self.summary.exit_code == 0 && self.records.is_empty();
        request.shell.batch(false, |output, screen| {
            self.write_records(output, screen, request.options)?;
            let omitted = self.budget.omitted;
            if omitted>0 {
                writeln!(output,"{omitted} more error{} omitted (use --error-limit 0 to show all collected errors)",if omitted==1 {""} else {"s"})?;
            }
            if self.summary.truncated {
                writeln!(output,"Diagnostic collection was truncated. Counts include only collected findings and more may exist.")?;
            }
            if concise || request.options.quiet || request.options.message_format == MessageFormat::Short {
                return Ok(());
            }
            if self.summary.command != "fmt" && (self.summary.cases.is_none() || !self.records.is_empty()) {
                self.summary.write_counts(output,omitted)?;
            }
            if show_summary {
                writeln!(
                    output,
                    "{}: {} succeeded, {} failed, {} incomplete",
                    self.summary.command,
                    self.summary.succeeded,
                    self.summary.failed,
                    self.summary.incomplete
                )?;
            }
            if let Some(hint) =
                explain::hint(self.records.iter().map(|record| record.code.as_str()))
            {
                writeln!(output, "{hint}")?;
            }
            Ok(())
        })?;
        if concise {
            request.completed(self.summary.succeeded)?;
        }
        if !request.options.quiet && !self.products.is_empty() {
            if request.shell.interactive() && io::stdout().is_terminal() {
                let cwd = Path::new(".").canonicalize().ok();
                let show = |verb: &str, name: &str, path: &Path| {
                    let path = cwd
                        .as_ref()
                        .and_then(|base| path.strip_prefix(base).ok())
                        .unwrap_or(path);
                    request
                        .shell
                        .action(verb, format_args!("{name}: {}", path.display()))
                };
                for product in &self.products {
                    show("Artifact", &product.name, &product.path)?;
                    for (name, path) in &product.dependencies {
                        show("Dependency", name, path)?;
                    }
                }
            } else {
                let mut output = io::stdout().lock();
                for product in &self.products {
                    product.write_text(&mut output)?;
                }
                output.flush()?;
            }
        }
        Ok(())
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
        source: Arc::new(source.clone()),
    })
}

fn title(record: &Record, color: bool) -> String {
    let mut tag = format!("{}[{}]", record.severity, human::escape(&record.code));
    if color {
        let style = if record.severity == "error" { 31 } else { 33 };
        tag = format!("\x1b[{style}m{tag}\x1b[0m");
    }
    format!("{tag}: {}", human::escape(&record.message))
}

fn context(record: &Record) -> String {
    if let Some(mode) = record.mode {
        return format!(" ({}, {mode})", human::escape(&record.context));
    }
    if record.context.is_empty()
        || record
            .location
            .as_ref()
            .is_some_and(|loc| loc.path == record.context.replace('\\', "/"))
    {
        String::new()
    } else {
        format!(" ({})", human::escape(&record.context))
    }
}

fn short(record: &Record, color: bool) -> String {
    let prefix = record
        .location
        .as_ref()
        .map_or_else(String::new, |location| {
            format!(
                "{}:{}:{}: ",
                human::escape(&location.path),
                location.start.line + 1,
                location.start.column + 1
            )
        });
    let mut line = format!("{prefix}{}", title(record, color));
    if let Some(label) = record
        .labels
        .iter()
        .find(|label| label.style == LabelStyle::Primary && !label.message.is_empty())
    {
        line.push_str(": ");
        line.push_str(&human::escape(&label.message));
    }
    line.push_str(&context(record));
    line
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
    use serde_json::{Value, from_str, json};
    use std::path::Path;

    fn render(record: &Record) -> String {
        human::render(record, 100, false)
    }

    #[test]
    fn display_limits_span_roots_and_preserve_real_collection_notices() {
        let mut report = Report::new("check");
        let mut output = Vec::new();
        let options = OutputOptions {
            message_format: MessageFormat::Short,
            error_limit: Some(1),
            ..Default::default()
        };
        let screen = terminal::detect(&io::stderr(), options);
        let diagnostic = Diagnostic::error(DiagnosticKind::UnexpectedToken);
        report.diagnostic("app", DiagnosticRecord::without_source(&diagnostic), |_| {
            None
        });
        report.write_records(&mut output, screen, options).unwrap();
        report.flushed = report.records.len();
        let depth = Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
            resource: "depth",
            limit: 2,
        });
        report.diagnostic("tool", DiagnosticRecord::without_source(&depth), |_| None);
        assert!(!report.summary.truncated);
        let limit = Diagnostic::truncation("semantic diagnostics", 1);
        report.diagnostic("tool", DiagnosticRecord::without_source(&limit), |_| None);
        report.operational("tool", "KG_INPUT", "missing input");
        report.sort_pending();
        report.write_records(&mut output, screen, options).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.lines().count(), 3, "{output}");
        assert!(output.contains("semantic diagnostics") && output.contains("KG_INPUT"));
        assert!(!output.contains("depth"));
        assert_eq!(report.budget.omitted, 1);
        let summary = serde_json::to_value(&report.summary).unwrap();
        assert_eq!(summary["errors_by_code"]["E0503"], 2);
        assert_eq!(summary["errors"], 4);
        assert_eq!(summary["truncated"], true);
    }

    #[test]
    fn post_commit_write_failure_preserves_products_and_counts_the_root_once() {
        let mut report = Report::new("build");
        let destination = "export/app.kbc";
        let mut writer = &mut [0u8; 1][..];
        let product = Product::standalone("app", "kbc", Path::new("immutable/app.kbc"));
        let result = writer.write_all(b"KBCE").map_err(|error| {
            CliError::message(1, format!("failed to write {destination}: {error}"))
        });
        report.published(product, result);
        let mut output = Vec::new();
        report.write_json(&mut output).unwrap();
        let records = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        let [error, artifact, summary] = &records[..] else {
            panic!("{records:?}")
        };
        assert_eq!(error["type"], "diagnostic");
        assert_eq!(error["code"], "KG_OUTPUT");
        assert!(error["message"].as_str().unwrap().contains(destination));
        assert_eq!(artifact["type"], "artifact");
        assert_eq!(artifact["path"], "immutable/app.kbc");
        assert_eq!(summary["succeeded"], 0);
        assert_eq!(summary["failed"], 1);
        assert_eq!(summary["exit_code"], 1);
        assert!(report.write_json(&mut writer).is_err());
    }

    #[test]
    fn short_escapes_operational_messages_and_root_contexts() {
        let mut untrusted = Report::new("check");
        untrusted.operational("root\nnext", "KG_INPUT", "line\r\n\x1b[2J");
        assert_eq!(
            short(&untrusted.records[0], false),
            r"error[KG_INPUT]: line\r\n\x1b[2J (root\nnext)"
        );
    }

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
        assert!(render(&report.records[0]).contains("    broken"));
        let mut details = record.clone();
        record.span.as_mut().unwrap().revision.0 += 1;
        record.labels.clear();
        report.source_diagnostic("app", record, &source);
        assert!(report.records[1].location.is_none());
        assert!(!report.records[1].notes.is_empty());
        assert!(!render(&report.records[1]).contains("broken"));
        assert_eq!(
            render(&report.records[0]),
            include_str!("../tests/fixtures/report/valid.human")
        );
        assert_eq!(
            serde_json::to_string(&report.records[0]).unwrap(),
            include_str!("../tests/fixtures/report/valid.json")
        );
        assert_eq!(
            render(&report.records[1]),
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
        let text = render(rendered);
        assert_eq!(text.matches("--> unicode.kgr:").count(), 1);
        assert!(text.contains("^ unknown name"));
        assert!(text.contains("- primary"));
        assert!(text.contains("help: check both names"));
        assert!(text.contains("help: rename both"));
        assert!(!text.contains("help: stale rename"));
    }
}
