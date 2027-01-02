//! CLI context and terminal styling for the shared diagnostic renderer.

use super::Record;
use kagari_source::presentation::render::Style;
use std::fmt::Write;

fn ansi(output: &mut String, style: Style, text: &str) {
    let code = match style {
        Style::Error | Style::Deletion => 31,
        Style::Warning => 33,
        Style::Secondary => 34,
        Style::Help => 36,
        Style::Insertion => 32,
    };
    let _ = write!(output, "\x1b[{code}m{text}\x1b[0m");
}

fn context(record: &Record) -> String {
    if let Some(mode) = record.mode {
        return format!(" ({}, {mode})", record.context);
    }
    if record.context.is_empty()
        || record
            .diagnostic
            .primary()
            .is_some_and(|(path, _)| path == record.context.replace('\\', "/"))
    {
        String::new()
    } else {
        format!(" ({})", record.context)
    }
}

pub(super) fn short(record: &Record, color: bool) -> String {
    record
        .diagnostic
        .short(&context(record), color.then_some(ansi))
}

pub(super) fn render(record: &Record, width: usize, color: bool) -> String {
    record
        .diagnostic
        .render(width, &context(record), color.then_some(ansi))
}

#[cfg(test)]
mod tests;
