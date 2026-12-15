//! Human diagnostics project retained byte locations onto terminal cells.

mod cells;
mod excerpt;
mod preview;

use super::{Record, context, title};
use std::fmt::Write;

/// Keep externally supplied text on one line and out of terminal control sequences.
pub(super) fn escape(text: &str) -> String {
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

struct Renderer {
    text: String,
    width: usize,
    color: bool,
}

impl Renderer {
    fn styled(&mut self, code: u8, text: &str) {
        if self.color {
            let _ = write!(self.text, "\x1b[{code}m{text}\x1b[0m");
        } else {
            self.text.push_str(text);
        }
    }

    fn help(&mut self, message: &str) {
        self.text.push_str("\n  = ");
        self.styled(36, "help");
        let _ = write!(self.text, ": {}", escape(message));
    }
}

pub(super) fn render(record: &Record, width: usize, color: bool) -> String {
    let mut output = Renderer {
        text: title(record, color) + &context(record),
        width,
        color,
    };
    output.excerpts(record);
    for label in &record.labels {
        if label.location.is_none() && !label.message.is_empty() {
            let _ = write!(
                output.text,
                "\n  = {} (location unavailable)",
                escape(&label.message)
            );
        }
    }
    for note in &record.notes {
        let _ = write!(output.text, "\n  = {}", escape(note));
    }
    for help in &record.helps {
        output.help(help);
    }
    for suggestion in &record.suggestions {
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

#[cfg(test)]
mod tests;
