//! Explicit and on-type formatting over the exact admitted text revision.

#[cfg(test)]
mod tests;

use crate::{
    language::{offset, range},
    scheduler::Pool,
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_format::{FormatError, IndentStyle, Options, format, format_on_type, format_range};
use kagari_source::source::SourceFile;
use lsp_types::{FormattingOptions, Position, Range, TextEdit};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, to_value};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use toml::from_str;

pub(crate) const PROJECT_OPTIONS_FILE: &str = "Kagari.tools.toml";

pub(crate) type ProjectOptions = Arc<OnceLock<Result<Options, String>>>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProjectFile {
    format: Options,
    #[serde(rename = "lint")]
    _lint: Option<IgnoredAny>,
}

pub(crate) struct Settings {
    pub(crate) projects: Vec<ProjectOptions>,
    pub(crate) max_width: Result<Option<usize>, String>,
}

impl Settings {
    pub(crate) fn options(&self, request: FormattingOptions) -> Result<Options, String> {
        let width = self.max_width.as_ref().map_err(Clone::clone)?;
        let effective = |mut options: Options| {
            options.max_width = width.unwrap_or(options.max_width);
            options.indent_width = request.tab_size as usize;
            options.indent_style = if request.insert_spaces {
                IndentStyle::Spaces
            } else {
                IndentStyle::Tabs
            };
            options
        };
        let mut agreed = None;
        for project in &self.projects {
            let loaded = project
                .get()
                .expect("style capture precedes formatting on the syntax lane");
            let options = effective(*loaded.as_ref().map_err(Clone::clone)?);
            if agreed.is_some_and(|previous| previous != options) {
                return Err(
                    "owning workspace roots disagree on effective formatting options".into(),
                );
            }
            agreed = Some(options);
        }
        Ok(agreed.unwrap_or_else(|| effective(Options::default())))
    }
}

/// Schedule a snapshot before any request can capture it. The syntax lane is FIFO
/// with one worker, so consumers on that lane always see a completed snapshot.
pub(crate) fn capture_project_options(lane: &Pool, root: &Path) -> ProjectOptions {
    let path = root.join(PROJECT_OPTIONS_FILE);
    let captured = ProjectOptions::default();
    let worker = captured.clone();
    if let Err(error) = lane.submit(move || {
        worker.get_or_init(|| project_options(path));
    }) {
        captured.get_or_init(|| Err(error));
    }
    captured
}

fn project_options(path: PathBuf) -> Result<Options, String> {
    match fs::read_to_string(&path) {
        Ok(text) => from_str::<ProjectFile>(&text)
            .map(|file| file.format)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Options::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub(crate) fn run(
    input: &SourceFile,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let output = match format(input, options, cancel) {
        Ok(output) => output,
        Err(FormatError::Diagnostics(_)) => return encode_edits(None),
        Err(error) => return Err(format!("cannot format document: {error:?}")),
    };
    encode_edits(minimal_edit(
        input,
        Span::new(0, input.text().len()),
        &output,
    )?)
}

pub(crate) fn run_range(
    input: &SourceFile,
    selection: Range,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let start = offset(input, selection.start).ok_or("invalid formatting range start")?;
    let end = offset(input, selection.end).ok_or("invalid formatting range end")?;
    let edit = match format_range(input, Span::new(start, end), options, cancel) {
        Ok(Some(edit)) => edit,
        Ok(None) | Err(FormatError::Diagnostics(_)) => return encode_edits(None),
        Err(error) => return Err(format!("cannot format range: {error:?}")),
    };
    let range = range(input, edit.range).ok_or("formatted edit has an invalid input span")?;
    encode_edits(Some(TextEdit::new(range, edit.replacement)))
}

// Changed ranges require a second full parse and a whole-file grammar and
// token comparison. Decline optional typing work before even scanning a long
// UTF-16 line; explicit formatting has no such interactive budget.
const MAX_ON_TYPE_BYTES: usize = 32 * 1024;

pub(crate) fn run_on_type(
    input: &SourceFile,
    position: Position,
    ch: &str,
    options: Options,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    cancel.check().map_err(|_| "on-type formatting cancelled")?;
    if input.text().len() > MAX_ON_TYPE_BYTES || !matches!(ch, ";" | "}") {
        return encode_edits(None);
    }
    let Some(caret) = offset(input, position) else {
        return encode_edits(None);
    };
    if !input.text()[..caret].ends_with(ch) {
        return encode_edits(None);
    }
    let edit = match format_on_type(input, caret, options, cancel) {
        Ok(Some(edit)) => edit,
        Ok(None) => return encode_edits(None),
        Err(error) => return Err(format!("cannot format on type: {error:?}")),
    };
    let edit = minimal_edit(input, edit.range, &edit.replacement)?;
    // Keep the typed token itself and the caret after it outside the change.
    encode_edits(edit.filter(|edit| edit.range.end < position))
}

fn encode_edits(edit: Option<TextEdit>) -> Result<Value, String> {
    to_value(edit.into_iter().collect::<Vec<_>>()).map_err(|error| error.to_string())
}

fn minimal_edit(input: &SourceFile, span: Span, output: &str) -> Result<Option<TextEdit>, String> {
    let original = input
        .text()
        .get(span.start..span.end)
        .ok_or("invalid formatting span")?;
    if original == output {
        return Ok(None);
    }
    let mut prefix = original
        .chars()
        .zip(output.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    if inside_crlf(original, prefix) || inside_crlf(output, prefix) {
        prefix -= 1;
    }
    let mut suffix = original[prefix..]
        .chars()
        .rev()
        .zip(output[prefix..].chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    if inside_crlf(original, original.len() - suffix) || inside_crlf(output, output.len() - suffix)
    {
        suffix -= 1;
    }
    let span = Span::new(span.start + prefix, span.end - suffix);
    let range = range(input, span).ok_or("formatted edit has an invalid input span")?;
    Ok(Some(TextEdit::new(
        range,
        output[prefix..output.len() - suffix].into(),
    )))
}

fn inside_crlf(text: &str, offset: usize) -> bool {
    offset > 0 && text.as_bytes().get(offset - 1..=offset) == Some(b"\r\n")
}
