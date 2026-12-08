//! Whole-document and range formatting over the exact admitted text revision.

use crate::language::{offset, range};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_format::{FormatError, Options, format, format_range};
use kagari_source::source::SourceFile;
use lsp_types::{FormattingOptions, Range, TextEdit};
use serde_json::{Value, to_value};

pub(crate) fn run(
    input: &SourceFile,
    options: FormattingOptions,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let output = match format(input, layout_options(options), cancel) {
        Ok(output) => output,
        Err(FormatError::Diagnostics(_)) => return encode_edits(None),
        Err(error) => return Err(format!("cannot format document: {error:?}")),
    };
    encode_edits(minimal_edit(input, &output)?)
}

pub(crate) fn run_range(
    input: &SourceFile,
    selection: Range,
    options: FormattingOptions,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let start = offset(input, selection.start).ok_or("invalid formatting range start")?;
    let end = offset(input, selection.end).ok_or("invalid formatting range end")?;
    let edit = match format_range(
        input,
        Span::new(start, end),
        layout_options(options),
        cancel,
    ) {
        Ok(Some(edit)) => edit,
        Ok(None) | Err(FormatError::Diagnostics(_)) => return encode_edits(None),
        Err(error) => return Err(format!("cannot format range: {error:?}")),
    };
    let range = range(input, edit.range).ok_or("formatted edit has an invalid input span")?;
    encode_edits(Some(TextEdit::new(range, edit.replacement)))
}

fn layout_options(options: FormattingOptions) -> Options {
    Options {
        indent_width: options.tab_size as usize,
        ..Options::default()
    }
}

fn encode_edits(edit: Option<TextEdit>) -> Result<Value, String> {
    to_value(edit.into_iter().collect::<Vec<_>>()).map_err(|error| error.to_string())
}

fn minimal_edit(input: &SourceFile, output: &str) -> Result<Option<TextEdit>, String> {
    let original = input.text();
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
    let span = Span::new(prefix, original.len() - suffix);
    let range = range(input, span).ok_or("formatted edit has an invalid input span")?;
    Ok(Some(TextEdit::new(
        range,
        output[prefix..output.len() - suffix].into(),
    )))
}

fn inside_crlf(text: &str, offset: usize) -> bool {
    offset > 0 && text.as_bytes().get(offset - 1..=offset) == Some(b"\r\n")
}
