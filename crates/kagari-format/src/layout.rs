//! Borrowed layout documents and the sole owner of width decisions.

use crate::{IndentStyle, Options};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::iter::repeat_n;

#[derive(Debug)]
pub(crate) enum Doc<'a> {
    Text(&'a str),
    SoftLine(&'static str),
    HardLine,
    BlankLine,
    LineSuffix(&'a str),
    IfBreak(&'static str),
    ItemLine { previous: usize, next: usize },
    Concat(Vec<Doc<'a>>),
    Indent(Box<Doc<'a>>),
    IndentIfBreak(Box<Doc<'a>>),
    Hug(Box<Doc<'a>>),
    HugPoint,
    Group(Box<Group<'a>>),
}

#[derive(Debug)]
pub(crate) struct Group<'a> {
    doc: Doc<'a>,
    summary: FlatSummary,
    hug_tail: bool,
}

#[derive(Debug, Clone, Copy)]
enum FlatSummary {
    Fixed(usize),
    Dynamic,
    Broken,
}

impl<'a> Doc<'a> {
    pub fn text(text: &'a str) -> Self {
        Self::Text(text)
    }

    pub fn soft(flat: &'static str) -> Self {
        Self::SoftLine(flat)
    }

    pub fn hard() -> Self {
        Self::HardLine
    }

    pub fn group(self, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        self.group_with_tail(false, cancel)
    }

    pub fn group_with_tail(
        self,
        hug_tail: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        // Once built, a child group supplies its flat summary to every parent.
        // Only tabs and suffixes need the actual column or following document.
        let summary = self.flat_summary(cancel)?;
        Ok(Self::Group(Box::new(Group {
            doc: self,
            summary,
            hug_tail,
        })))
    }

    pub fn indent(self) -> Self {
        Self::Indent(Box::new(self))
    }

    pub fn fixed_width(&self, cancel: &CancellationToken) -> Result<Option<usize>, Cancelled> {
        Ok(match self.flat_summary(cancel)? {
            FlatSummary::Fixed(width) => Some(width),
            FlatSummary::Dynamic | FlatSummary::Broken => None,
        })
    }

    fn flat_summary(&self, cancel: &CancellationToken) -> Result<FlatSummary, Cancelled> {
        cancel.check()?;
        Ok(match self {
            Self::Text(text) => fixed_text_width(text, cancel)?,
            Self::SoftLine(text) => FlatSummary::Fixed(text.len()),
            Self::IfBreak(_) | Self::HugPoint => FlatSummary::Fixed(0),
            Self::HardLine | Self::BlankLine | Self::ItemLine { .. } => FlatSummary::Broken,
            Self::LineSuffix(_) => FlatSummary::Dynamic,
            Self::Group(group) => group.summary,
            Self::Indent(inner) | Self::IndentIfBreak(inner) | Self::Hug(inner) => {
                inner.flat_summary(cancel)?
            }
            Self::Concat(parts) => {
                let mut summary = FlatSummary::Fixed(0);
                for part in parts {
                    summary = match (summary, part.flat_summary(cancel)?) {
                        (_, FlatSummary::Broken) => return Ok(FlatSummary::Broken),
                        (FlatSummary::Fixed(left), FlatSummary::Fixed(right)) => {
                            FlatSummary::Fixed(left.saturating_add(right))
                        }
                        _ => FlatSummary::Dynamic,
                    };
                }
                summary
            }
        })
    }
}

fn fixed_text_width(text: &str, cancel: &CancellationToken) -> Result<FlatSummary, Cancelled> {
    let mut width = 0;
    let mut has_tab = false;
    for chunk in text.as_bytes().chunks(4096) {
        cancel.check()?;
        for &byte in chunk {
            match byte {
                b'\r' | b'\n' => return Ok(FlatSummary::Broken),
                b'\t' => has_tab = true,
                byte if byte & 0xc0 != 0x80 => width += 1,
                _ => {}
            }
        }
    }
    Ok(if has_tab {
        FlatSummary::Dynamic
    } else {
        FlatSummary::Fixed(width)
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Budget {
    pub bytes: usize,
    pub lines: usize,
}

impl Budget {
    pub(crate) fn fits(self, text: &str) -> bool {
        self.after(text).is_some()
    }

    fn after(self, text: &str) -> Option<Self> {
        let bytes = self.bytes.checked_sub(text.len())?;
        let mut lines = self.lines;
        // Match str::lines across writes: a partial line can be continued,
        // and a final LF closes a line without starting another one.
        for line in text.split_inclusive('\n') {
            if lines == 0 {
                return None;
            }
            lines -= usize::from(line.ends_with('\n'));
        }
        Some(Self { bytes, lines })
    }
}

#[derive(Debug)]
enum PrintError {
    Cancelled(Cancelled),
    Limit,
}

impl From<Cancelled> for PrintError {
    fn from(error: Cancelled) -> Self {
        Self::Cancelled(error)
    }
}

struct Output {
    text: String,
    remaining: Option<Budget>,
}

impl Output {
    fn push_str(&mut self, text: &str) -> Result<(), PrintError> {
        if let Some(budget) = &mut self.remaining {
            *budget = budget.after(text).ok_or(PrintError::Limit)?;
        }
        self.text.push_str(text);
        Ok(())
    }

    fn spaces(&mut self, count: usize) -> Result<(), PrintError> {
        if let Some(budget) = &mut self.remaining {
            if count > 0 && budget.lines == 0 {
                return Err(PrintError::Limit);
            }
            budget.bytes = budget.bytes.checked_sub(count).ok_or(PrintError::Limit)?;
        }
        self.text.extend(repeat_n(' ', count));
        Ok(())
    }
}

pub(crate) fn print(
    doc: &Doc<'_>,
    options: Options,
    newline: &str,
    cancel: &CancellationToken,
) -> Result<String, Cancelled> {
    let mut output = print_fragment(doc, options, newline, "", None, cancel)?
        .expect("unlimited document output");
    while output.ends_with(['\r', '\n']) {
        output.pop();
    }
    output.push_str(newline);
    cancel.check()?;
    Ok(output)
}

pub(crate) fn print_fragment(
    doc: &Doc<'_>,
    options: Options,
    newline: &str,
    prefix: &str,
    budget: Option<Budget>,
    cancel: &CancellationToken,
) -> Result<Option<String>, Cancelled> {
    let line_indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let column = advance_column(0, prefix, options.indent_width);
    let mut printer = Printer {
        output: Output {
            text: String::new(),
            remaining: budget,
        },
        column,
        pending_indent: None,
        breaks: 0,
        suffixes: Vec::new(),
        line_indent,
        line_indent_column: advance_column(0, line_indent, options.indent_width),
        base_column: column,
        options,
        newline,
        cancel,
    };
    let result = printer
        .write(doc, 0, false)
        .and_then(|()| printer.flush_suffixes());
    cancel.check()?;
    match result {
        Ok(()) => {
            debug_assert!(printer.suffixes.is_empty());
            Ok(Some(printer.output.text))
        }
        Err(PrintError::Limit) => Ok(None),
        Err(PrintError::Cancelled(error)) => Err(error),
    }
}

fn advance_column(column: usize, text: &str, tab_width: usize) -> usize {
    let advance = |column: usize, ch| {
        let step = match ch {
            '\t' => tab_width - column % tab_width,
            _ => 1,
        };
        column.saturating_add(step)
    };
    if let Some((_, tail)) = text.rsplit_once(['\r', '\n']) {
        tail.chars().fold(0usize, advance)
    } else {
        text.chars().fold(column, advance)
    }
}

struct Printer<'text, 'run> {
    output: Output,
    column: usize,
    pending_indent: Option<usize>,
    breaks: usize,
    suffixes: Vec<&'text str>,
    line_indent: &'run str,
    line_indent_column: usize,
    base_column: usize,
    options: Options,
    newline: &'run str,
    cancel: &'run CancellationToken,
}

impl<'text> Printer<'text, '_> {
    fn write(&mut self, doc: &Doc<'text>, depth: usize, flat: bool) -> Result<(), PrintError> {
        self.cancel.check()?;
        match doc {
            Doc::Text(text) => self.write_text(text, depth)?,
            Doc::LineSuffix(text) => self.suffixes.push(text),
            Doc::IfBreak(text) if !flat => self.write_text(text, depth)?,
            Doc::IfBreak(_) => {}
            Doc::SoftLine(text) if flat && self.suffixes.is_empty() => {
                self.write_text(text, depth)?
            }
            Doc::SoftLine(_) | Doc::HardLine => self.line_break(depth, 1)?,
            Doc::BlankLine => self.line_break(depth, 2)?,
            Doc::ItemLine { previous, next } => {
                let next_column = self
                    .base_column
                    .saturating_add(depth.saturating_mul(self.options.indent_width));
                let compact =
                    next_column.saturating_add((*previous).max(*next)) <= self.options.max_width;
                self.line_break(depth, if compact { 1 } else { 2 })?;
            }
            Doc::Concat(parts) => {
                for part in parts {
                    self.write(part, depth, flat)?;
                }
            }
            Doc::Indent(inner) => self.write(inner, depth + 1, flat)?,
            Doc::IndentIfBreak(inner) => self.write(inner, depth + usize::from(!flat), flat)?,
            Doc::Hug(inner) => self.write(inner, depth, false)?,
            Doc::HugPoint => {}
            Doc::Group(group) => {
                let column = self.pending_indent.map_or(self.column, |indent| {
                    self.base_column.saturating_add(indent)
                });
                let fits = flat
                    || self.suffixes.is_empty() && group.fits(column, self.options, self.cancel)?;
                self.write(&group.doc, depth, fits)?;
            }
        }
        Ok(())
    }

    fn write_text(&mut self, text: &str, depth: usize) -> Result<(), PrintError> {
        if text.is_empty() {
            return Ok(());
        }
        // A deferred line comment must reach the output before any later text.
        // Width decisions never consume the suffix queue.
        if !self.suffixes.is_empty() {
            if text == " " {
                return Ok(());
            }
            self.line_break(depth, 1)?;
        }
        self.write_indent()?;
        self.output.push_str(text)?;
        self.column = advance_column(self.column, text, self.options.indent_width);
        self.breaks = 0;
        Ok(())
    }

    fn write_indent(&mut self) -> Result<(), PrintError> {
        let Some(indent) = self.pending_indent.take() else {
            return Ok(());
        };
        self.output.push_str(self.line_indent)?;
        let mut column = self.line_indent_column;
        let block_column = column.saturating_add(indent);
        let tab_width = self.options.indent_width;
        if self.options.indent_style == IndentStyle::Tabs {
            while tab_width - column % tab_width <= block_column - column {
                self.output.push_str("\t")?;
                column += tab_width - column % tab_width;
            }
        }
        self.column = self.base_column.saturating_add(indent);
        self.output.spaces(self.column - column)
    }

    fn flush_suffixes(&mut self) -> Result<(), PrintError> {
        if self.suffixes.is_empty() {
            return Ok(());
        }
        self.write_indent()?;
        for suffix in self.suffixes.drain(..) {
            self.cancel.check()?;
            self.output.push_str(" ")?;
            self.output.push_str(suffix)?;
            self.column = advance_column(
                self.column.saturating_add(1),
                suffix,
                self.options.indent_width,
            );
        }
        self.breaks = 0;
        Ok(())
    }

    fn line_break(&mut self, depth: usize, lines: usize) -> Result<(), PrintError> {
        self.flush_suffixes()?;
        for _ in self.breaks..lines {
            self.output.push_str(self.newline)?;
        }
        self.breaks = self.breaks.max(lines);
        self.column = 0;
        self.pending_indent = Some(depth.saturating_mul(self.options.indent_width));
        Ok(())
    }
}

impl Group<'_> {
    fn fits(
        &self,
        column: usize,
        options: Options,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let flat = match self.summary {
            FlatSummary::Fixed(width) => Ok(column.saturating_add(width) <= options.max_width),
            FlatSummary::Broken => Ok(false),
            FlatSummary::Dynamic => FlatProbe::new(column, options, cancel).visit(&self.doc),
        }?;
        if flat || !self.hug_tail {
            return Ok(flat);
        }
        let mut probe = FlatProbe::new(column, options, cancel);
        probe.hug_head = true;
        Ok(probe.visit(&self.doc)? && probe.reached_point)
    }
}

#[derive(Clone, Copy)]
struct FlatProbe<'a> {
    column: usize,
    limit: usize,
    tab_width: usize,
    suffix: bool,
    hug_head: bool,
    in_hug: bool,
    reached_point: bool,
    cancel: &'a CancellationToken,
}

impl<'a> FlatProbe<'a> {
    fn new(column: usize, options: Options, cancel: &'a CancellationToken) -> Self {
        Self {
            column,
            limit: options.max_width,
            tab_width: options.indent_width,
            suffix: false,
            hug_head: false,
            in_hug: false,
            reached_point: false,
            cancel,
        }
    }

    fn visit(&mut self, doc: &Doc<'_>) -> Result<bool, Cancelled> {
        self.cancel.check()?;
        match doc {
            Doc::Text(text) => self.text(text),
            Doc::IfBreak(_) => Ok(true),
            Doc::HugPoint => {
                self.reached_point = self.in_hug;
                Ok(true)
            }
            Doc::SoftLine(text) => {
                if self.suffix {
                    Ok(false)
                } else {
                    self.text(text)
                }
            }
            Doc::HardLine | Doc::BlankLine | Doc::ItemLine { .. } => Ok(false),
            Doc::LineSuffix(text) => {
                self.column = self.column.saturating_add(1);
                let fits = self.text_width(text)?;
                self.suffix = true;
                Ok(fits)
            }
            Doc::Indent(inner) | Doc::IndentIfBreak(inner) => self.visit(inner),
            Doc::Hug(inner) => {
                if self.hug_head && !self.in_hug {
                    let mut whole_argument = *self;
                    whole_argument.hug_head = false;
                    if whole_argument.visit(inner)? {
                        // The argument itself would stay flat. The complete
                        // list only overflowed once its closing tokens counted.
                        return Ok(false);
                    }
                }
                let was_inside = self.in_hug;
                self.in_hug |= self.hug_head;
                let fits = self.visit(inner);
                self.in_hug = was_inside;
                fits
            }
            Doc::Group(group) if self.hug_head => self.visit(&group.doc),
            Doc::Group(group) => match group.summary {
                FlatSummary::Fixed(0) if self.suffix => self.visit(&group.doc),
                FlatSummary::Fixed(width) => Ok(self.advance(width)),
                FlatSummary::Broken => Ok(false),
                FlatSummary::Dynamic => self.visit(&group.doc),
            },
            Doc::Concat(parts) => {
                for part in parts {
                    if !self.visit(part)? {
                        return Ok(false);
                    }
                    if self.reached_point {
                        break;
                    }
                }
                Ok(true)
            }
        }
    }

    fn advance(&mut self, width: usize) -> bool {
        self.column = self.column.saturating_add(width);
        (width == 0 || !self.suffix) && self.column <= self.limit
    }

    fn text(&mut self, text: &str) -> Result<bool, Cancelled> {
        if self.suffix && !text.is_empty() {
            return Ok(false);
        }
        self.text_width(text)
    }

    fn text_width(&mut self, text: &str) -> Result<bool, Cancelled> {
        for (index, ch) in text.chars().enumerate() {
            if index.is_multiple_of(1024) {
                self.cancel.check()?;
            }
            match ch {
                '\r' | '\n' => return Ok(false),
                '\t' => {
                    self.column = self
                        .column
                        .saturating_add(self.tab_width - self.column % self.tab_width)
                }
                _ => self.column = self.column.saturating_add(1),
            }
            if self.column > self.limit {
                return Ok(false);
            }
        }
        Ok(self.column <= self.limit)
    }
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
            ]).group(&CancellationToken::default()).unwrap();
            let flat = format!("call({comment} value)");
            let fit = flat.chars().count();
            let render = |max_width| print(
                &doc,
                Options { indent_width, max_width, ..Default::default() },
                newline,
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
        .group(&CancellationToken::default())
        .unwrap();
        assert_eq!(
            print(&list, Options::default(), "\n", &Default::default()).unwrap(),
            "call(first, second)\n"
        );
        let narrow = Options {
            max_width: 12,
            indent_width: 2,
            ..Options::default()
        };
        assert_eq!(
            print(&list, narrow, "\r\n", &Default::default()).unwrap(),
            "call(\r\n  first,\r\n  second\r\n)\r\n"
        );
        let literal = Doc::Concat(vec![Doc::hard(), Doc::text("\"first\n  second\n\"")]).indent();
        let width_one = Options {
            max_width: 1,
            ..Options::default()
        };
        assert_eq!(
            print(&literal, width_one, "\r\n", &Default::default()).unwrap(),
            "\r\n    \"first\n  second\n\"\r\n"
        );
    }

    #[test]
    fn suffixes_are_measured_and_drain_before_code_or_eof() {
        let cancel = CancellationToken::default();
        let suffix = Doc::Concat(vec![
            Doc::text("a"),
            Doc::soft(" "),
            Doc::text("b"),
            Doc::LineSuffix("// c"),
        ])
        .group(&cancel)
        .unwrap();
        let render = |width| {
            print(
                &suffix,
                Options {
                    max_width: width,
                    ..Options::default()
                },
                "\n",
                &cancel,
            )
            .unwrap()
        };
        assert_eq!(render(8), "a b // c\n");
        assert_eq!(render(7), "a\nb // c\n");

        let doc = Doc::Concat(vec![
            Doc::text("first"),
            Doc::LineSuffix("// first"),
            Doc::LineSuffix("// second"),
            Doc::BlankLine,
            Doc::BlankLine,
            Doc::text("next"),
            Doc::LineSuffix("// before literal"),
            Doc::text("\"line\nstill\""),
            Doc::LineSuffix("// at end"),
        ]);
        assert_eq!(
            print_fragment(&doc, Options::default(), "\r\n", "", None, &cancel)
                .unwrap()
                .unwrap(),
            "first // first // second\r\n\r\nnext // before literal\r\n\"line\nstill\" // at end",
        );
        cancel.cancel();
        assert!(print(&doc, Options::default(), "\n", &cancel).is_err());
    }

    #[test]
    fn bounded_output_refuses_expansion_before_appending() {
        let mut output = Output {
            text: String::new(),
            remaining: Some(Budget { bytes: 8, lines: 1 }),
        };
        output.push_str("x").unwrap();
        assert!(matches!(output.spaces(8), Err(PrintError::Limit)));
        assert!(matches!(output.push_str("🙂🙂"), Err(PrintError::Limit)));
        assert!(matches!(output.push_str("\ny"), Err(PrintError::Limit)));
        assert_eq!(output.text, "x");
        output.push_str("\r").unwrap();
        output.push_str("\n").unwrap();
        assert!(matches!(output.spaces(1), Err(PrintError::Limit)));
        assert_eq!(output.text, "x\r\n");
    }

    #[test]
    fn fragment_budget_counts_alignment_multiline_text_and_final_suffix() {
        let cancel = CancellationToken::default();
        let doc = Doc::Concat(vec![
            Doc::text("a"),
            Doc::hard().indent(),
            Doc::text("b\nc"),
            Doc::LineSuffix("// 🙂"),
        ]);
        let options = Options {
            indent_style: IndentStyle::Tabs,
            ..Options::default()
        };
        let render = |bytes, lines| {
            print_fragment(
                &doc,
                options,
                "\r\n",
                "  x",
                Some(Budget { bytes, lines }),
                &cancel,
            )
        };
        let expected = "a\r\n  \t   b\nc // 🙂";
        assert_eq!(
            render(expected.len(), 3).unwrap().as_deref(),
            Some(expected)
        );
        assert_eq!(render(expected.len() - 1, 3).unwrap(), None);
        assert_eq!(render(expected.len(), 2).unwrap(), None);
        cancel.cancel();
        assert!(matches!(render(0, 0), Err(Cancelled)));
    }

    #[test]
    fn tab_stops_measure_the_existing_prefix_and_preserve_range_alignment() {
        let cancel = CancellationToken::default();
        let doc = Doc::Concat(vec![
            Doc::text("f("),
            Doc::Concat(vec![Doc::soft(""), Doc::text("\tx")]).indent(),
            Doc::soft(""),
            Doc::text(")"),
        ])
        .group(&cancel)
        .unwrap();
        let render = |width| {
            print_fragment(
                &doc,
                Options {
                    indent_style: IndentStyle::Tabs,
                    indent_width: 4,
                    max_width: width,
                    ..Options::default()
                },
                "\n",
                "  x",
                None,
                &cancel,
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(render(10), "f(\tx)");
        assert_eq!(render(9), "f(\n  \t   \tx\n   )");
    }
}
