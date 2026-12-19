//! Small layout documents and the sole owner of width decisions.

use crate::Options;
use kagari_base::cancellation::{CancellationToken, Cancelled};

#[derive(Debug, Clone)]
pub(crate) enum Doc {
    Text(String),
    RequiredLine,
    Line { flat: &'static str, hard: bool },
    Concat(Vec<Doc>),
    Indent(Box<Doc>),
    Group(Box<Doc>),
}

impl Doc {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn soft(flat: &'static str) -> Self {
        Self::Line { flat, hard: false }
    }

    pub fn hard() -> Self {
        Self::Line {
            flat: " ",
            hard: true,
        }
    }

    pub fn group(self) -> Self {
        Self::Group(Box::new(self))
    }

    pub fn indent(self) -> Self {
        Self::Indent(Box::new(self))
    }
}

pub(crate) fn print(
    doc: &Doc,
    options: Options,
    newline: &str,
    fragment_prefix: Option<&str>,
    cancel: &CancellationToken,
) -> Result<String, Cancelled> {
    let prefix = fragment_prefix.unwrap_or("");
    let line_indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let column = measured_column(prefix, options.indent_width);
    let alignment = column - measured_column(line_indent, options.indent_width);
    let mut printer = Printer {
        output: String::new(),
        column,
        pending_indent: None,
        line_indent,
        base_column: column,
        alignment,
        width: options.max_width,
        indent: options.indent_width,
        newline,
        cancel,
    };
    printer.write(doc, 0, false)?;
    if fragment_prefix.is_none() {
        while printer.output.ends_with(['\r', '\n']) {
            printer.output.pop();
        }
        printer.output.push_str(newline);
    }
    cancel.check()?;
    Ok(printer.output)
}

fn measured_column(text: &str, tab_size: usize) -> usize {
    text.chars().fold(0, |column, ch| match ch {
        '\t' => column + tab_size - column % tab_size,
        _ => column + 1,
    })
}

struct Printer<'a> {
    output: String,
    column: usize,
    pending_indent: Option<usize>,
    line_indent: &'a str,
    base_column: usize,
    alignment: usize,
    width: usize,
    indent: usize,
    newline: &'a str,
    cancel: &'a CancellationToken,
}

impl Printer<'_> {
    fn write(&mut self, doc: &Doc, depth: usize, flat: bool) -> Result<(), Cancelled> {
        self.cancel.check()?;
        match doc {
            Doc::Text(text) => {
                if !text.is_empty() {
                    if let Some(indent) = self.pending_indent.take() {
                        self.output.push_str(self.line_indent);
                        self.output.push_str(&" ".repeat(self.alignment + indent));
                        self.column = self.base_column + indent;
                    }
                    self.output.push_str(text);
                    self.column = text
                        .rsplit_once('\n')
                        .map_or(self.column + text.chars().count(), |(_, tail)| {
                            tail.chars().count()
                        });
                }
            }
            Doc::RequiredLine => self.line_break(depth),
            Doc::Line {
                flat: replacement,
                hard,
            } => {
                if flat && !hard {
                    self.write(&Doc::text(*replacement), depth, flat)?;
                } else {
                    self.line_break(depth);
                }
            }
            Doc::Concat(parts) => {
                for part in parts {
                    self.write(part, depth, flat)?;
                }
            }
            Doc::Indent(inner) => self.write(inner, depth + 1, flat)?,
            Doc::Group(inner) => {
                let column = self
                    .pending_indent
                    .map_or(self.column, |indent| self.base_column + indent);
                let remaining = self.width.saturating_sub(column);
                let fits = flat || flat_width(inner, remaining, self.cancel)?.is_some();
                self.write(inner, depth, fits)?;
            }
        }
        Ok(())
    }

    fn line_break(&mut self, depth: usize) {
        self.output.push_str(self.newline);
        self.column = 0;
        self.pending_indent = Some(depth * self.indent);
    }
}

fn flat_width(
    doc: &Doc,
    budget: usize,
    cancel: &CancellationToken,
) -> Result<Option<usize>, Cancelled> {
    cancel.check()?;
    let width = match doc {
        Doc::Text(text) if !text.contains(['\r', '\n']) => Some(text.chars().count()),
        Doc::Text(_) | Doc::RequiredLine | Doc::Line { hard: true, .. } => None,
        Doc::Line { flat, .. } => Some(flat.len()),
        Doc::Indent(inner) | Doc::Group(inner) => flat_width(inner, budget, cancel)?,
        Doc::Concat(parts) => {
            let mut used = 0;
            for part in parts {
                let Some(width) = flat_width(part, budget.saturating_sub(used), cancel)? else {
                    return Ok(None);
                };
                used += width;
                if used > budget {
                    return Ok(None);
                }
            }
            Some(used)
        }
    };
    Ok(width.filter(|width| *width <= budget))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::{bool::ANY, prelude::ProptestConfig, prop_assert_eq, proptest};

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn property_layout_exact_fit_preserves_opaque_comment_text(
            count in 1..32usize,
            indent_width in 1..17usize,
            crlf in ANY,
        ) {
            let newline = if crlf { "\r\n" } else { "\n" };
            let comment = format!("/*{} */", "🙂 ".repeat(count));
            let doc = Doc::Concat(vec![
                Doc::text("call("),
                Doc::Concat(vec![Doc::soft(""), Doc::text(&comment), Doc::soft(" "), Doc::text("value")]).indent(),
                Doc::soft(""),
                Doc::text(")"),
            ]).group();
            let flat = format!("call({comment} value)");
            let fit = flat.chars().count();
            let render = |max_width| print(
                &doc,
                Options { indent_width, max_width, ..Default::default() },
                newline,
                None,
                &CancellationToken::default(),
            ).unwrap();
            let padding = " ".repeat(indent_width);
            prop_assert_eq!(render(fit), format!("{flat}{newline}"));
            prop_assert_eq!(
                render(fit - 1),
                format!("call({newline}{padding}{comment}{newline}{padding}value{newline}){newline}")
            );
        }
    }

    #[test]
    fn groups_choose_width_and_nested_indentation_without_syntax() {
        let list = Doc::Concat(vec![
            Doc::text("call("),
            Doc::Concat(vec![
                Doc::soft(""),
                Doc::text("first,"),
                Doc::soft(" "),
                Doc::text("second"),
            ])
            .indent(),
            Doc::soft(""),
            Doc::text(")"),
        ])
        .group();
        assert_eq!(
            print(&list, Options::default(), "\n", None, &Default::default()).unwrap(),
            "call(first, second)\n"
        );
        let narrow = Options {
            max_width: 12,
            indent_width: 2,
            ..Options::default()
        };
        assert_eq!(
            print(&list, narrow, "\r\n", None, &Default::default()).unwrap(),
            "call(\r\n  first,\r\n  second\r\n)\r\n"
        );
        let literal = Doc::Concat(vec![Doc::hard(), Doc::text("\"first\n  second\n\"")]).indent();
        let width_one = Options {
            max_width: 1,
            ..Options::default()
        };
        assert_eq!(
            print(&literal, width_one, "\r\n", None, &Default::default()).unwrap(),
            "\r\n    \"first\n  second\n\"\r\n"
        );
    }
}
