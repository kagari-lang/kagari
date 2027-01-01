//! Preview each member of a suggestion against its original revision.

use super::{
    Edit, Renderer, Style,
    cells::{Line, MIN_CELLS},
    escape,
};

use std::{fmt::Write, iter};

impl Renderer {
    pub(super) fn preview(&mut self, edit: &Edit) {
        let site = &edit.location;
        let deletion = edit.replacement.is_empty();
        let symbol = if deletion { "-" } else { "+" };
        let _ = write!(
            self.text,
            "\n    {symbol} {}:{}:{}",
            escape(&site.path),
            site.start.line + 1,
            site.start.column + 1
        );
        if site.byte_start != site.byte_end {
            let _ = write!(self.text, "..{}:{}", site.end.line + 1, site.end.column + 1);
        }
        let width = self.width.saturating_sub(6);
        let before = self.text.len();
        if width >= MIN_CELLS && self.preview_rows(edit, symbol, width).is_some() {
            return;
        }
        self.text.truncate(before);
        if deletion {
            self.text.push_str(" delete");
        } else {
            let _ = write!(self.text, " {}", escape(&edit.replacement));
        }
    }

    fn preview_rows(&mut self, edit: &Edit, symbol: &str, width: usize) -> Option<()> {
        let deletion = edit.replacement.is_empty();
        let site = &edit.location;
        let changed = if deletion {
            &site.source.text()[site.byte_start..site.byte_end]
        } else {
            edit.replacement.as_str()
        };
        let first = site.source.line_text(site.start.line)?;
        let last = site.source.line_text(site.end.line)?;
        let rows = changed.split('\n').count();
        for (row, part) in changed.split('\n').enumerate() {
            if rows > 6 && (2..rows - 2).contains(&row) {
                if row == 2 {
                    self.text.push_str("\n    | …");
                }
                continue;
            }
            let mut text = String::new();
            if row == 0 {
                text.push_str(&first[..site.start.column]);
            }
            let start = text.len();
            if row + 1 == rows {
                text.push_str(part);
            } else {
                text.push_str(part.strip_suffix('\r').unwrap_or(part));
            }
            let end = text.len();
            if row + 1 == rows {
                text.push_str(&last[site.end.column..]);
            }
            let line = Line::new(&text);
            let cells = line.mark(start..end);
            for crop in line.crops(iter::once(cells.clone()), width)? {
                let _ = write!(self.text, "\n    | {crop}");
                if let Some(visible) = crop.visible(&cells) {
                    let _ = write!(self.text, "\n    | {}", " ".repeat(visible.start));
                    self.styled(
                        if deletion {
                            Style::Deletion
                        } else {
                            Style::Insertion
                        },
                        &symbol.repeat(visible.len()),
                    );
                }
            }
        }
        Some(())
    }
}
