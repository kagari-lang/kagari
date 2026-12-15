//! File and line windows preserve producer order for overlapping labels.

use super::{
    Renderer,
    cells::{Line, MIN_CELLS},
    escape,
};
use crate::report::{Location, Record};
use kagari_source::presentation::LabelStyle;
use std::{collections::BTreeSet, fmt::Write};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy)]
struct Mark<'a> {
    location: &'a Location,
    message: &'a str,
    style: LabelStyle,
    order: usize,
}

impl Mark<'_> {
    fn start(self) -> usize {
        self.location.start.line
    }

    fn last(self) -> usize {
        let end = &self.location.end;
        end.line - usize::from(end.column == 0 && end.line > self.start())
    }

    fn symbol(self) -> char {
        match self.style {
            LabelStyle::Primary => '^',
            LabelStyle::Secondary => '-',
        }
    }
}

#[derive(Default)]
struct Window<'a> {
    marks: Vec<Mark<'a>>,
    lines: BTreeSet<usize>,
}

impl<'a> Window<'a> {
    fn add(&mut self, mark: Mark<'a>) {
        let start = mark.start();
        let last = mark.last();
        if let Some(&previous) = self.lines.last() {
            self.lines.extend(previous + 1..start);
        }
        if last - start < 6 {
            self.lines.extend(start..=last);
        } else {
            self.lines.extend([start, start + 1, last - 1, last]);
        }
        self.marks.push(mark);
    }

    fn gutter(&self, line: usize, digits: usize, numbered: bool) -> String {
        let mut gutter = if numbered {
            format!("\n {:>digits$} | ", line + 1)
        } else {
            format!("\n {:digits$} | ", "")
        };
        let single = gutter.len();
        for mark in &self.marks {
            if mark.start() == mark.last() {
                continue;
            }
            gutter.push(if line == mark.start() && numbered {
                '╭'
            } else if line == mark.last() && numbered {
                '╰'
            } else if (mark.start()..mark.last()).contains(&line) {
                '│'
            } else {
                ' '
            });
        }
        if gutter.len() > single {
            gutter.push(' ');
        }
        gutter
    }
}

impl Renderer {
    pub(super) fn excerpts(&mut self, record: &Record) {
        let mut marks = Vec::new();
        if let Some(location) = &record.location {
            let primary = record
                .labels
                .iter()
                .find(|label| label.style == LabelStyle::Primary && label.location.is_some());
            marks.push(Mark {
                location,
                message: primary.map_or("", |label| &label.message),
                style: LabelStyle::Primary,
                order: 0,
            });
        }
        for label in &record.labels {
            if let Some(location) = &label.location
                && label.style == LabelStyle::Secondary
            {
                marks.push(Mark {
                    location,
                    message: &label.message,
                    style: label.style,
                    order: marks.len(),
                });
            }
        }
        let mut files: Vec<Vec<Mark<'_>>> = Vec::new();
        for mark in marks {
            let site = mark.location;
            if let Some(file) = files.iter_mut().find(|file| {
                let first = file[0].location;
                first.source.origin_id() == site.source.origin_id()
                    && first.revision == site.revision
            }) {
                file.push(mark);
            } else {
                files.push(vec![mark]);
            }
        }
        let primary_color = if record.severity == "warning" { 33 } else { 31 };
        for mut file in files {
            file.sort_by_key(|mark| mark.start());
            let mut windows = Vec::new();
            let mut window = Window::default();
            for mark in file {
                if window
                    .lines
                    .last()
                    .is_some_and(|last| mark.start() > last + 4)
                {
                    windows.push(window);
                    window = Window::default();
                }
                window.add(mark);
            }
            windows.push(window);
            for window in &mut windows {
                window.marks.sort_by_key(|mark| mark.order);
            }
            windows.sort_by_key(|window| window.marks[0].order);
            for window in windows {
                self.window(&window, primary_color);
            }
        }
    }

    fn header(&mut self, location: &Location) {
        let _ = write!(
            self.text,
            "\n  --> {}:{}:{}",
            escape(&location.path),
            location.start.line + 1,
            location.start.column + 1
        );
    }

    fn window(&mut self, window: &Window<'_>, primary_color: u8) {
        let first = window.marks[0].location;
        let digits = (window.lines.last().unwrap() + 1).to_string().len();
        let prefix = window.gutter(first.start.line, digits, true);
        let width = self
            .width
            .saturating_sub(prefix.trim_start_matches('\n').width());
        let before = self.text.len();
        if width >= MIN_CELLS && self.rows(window, digits, width, primary_color).is_some() {
            return;
        }
        self.text.truncate(before);
        for mark in &window.marks {
            self.header(mark.location);
            if !mark.message.is_empty() {
                let _ = write!(self.text, " {} {}", mark.symbol(), escape(mark.message));
            }
        }
    }

    fn rows(
        &mut self,
        window: &Window<'_>,
        digits: usize,
        width: usize,
        primary_color: u8,
    ) -> Option<()> {
        let first = window.marks[0].location;
        self.header(first);
        let mut previous = None;
        for &index in &window.lines {
            if let Some(last) = previous
                && index > last + 1
            {
                let _ = write!(self.text, "{}…", window.gutter(last + 1, digits, false));
            }
            previous = Some(index);
            let source = first.source.line_text(index)?;
            let line = Line::new(source);
            let mut marks = Vec::new();
            for &mark in &window.marks {
                if !(mark.start()..=mark.last()).contains(&index) {
                    continue;
                }
                let site = mark.location;
                let start = if index == mark.start() {
                    site.start.column
                } else {
                    0
                };
                let end = if index == site.end.line {
                    site.end.column
                } else {
                    source.len()
                };
                marks.push((mark, line.mark(start..end)));
            }
            let crops = line.crops(marks.iter().map(|(_, cells)| cells.clone()), width)?;
            let marker_row = window.gutter(index, digits, false);
            for (slot, crop) in crops.iter().enumerate() {
                let _ = write!(self.text, "{}{crop}", window.gutter(index, digits, true));
                for (mark, cells) in &marks {
                    let Some(visible) = crop.visible(cells) else {
                        continue;
                    };
                    self.text.push_str(&marker_row);
                    self.text.push_str(&" ".repeat(visible.start));
                    let color = if mark.style == LabelStyle::Primary {
                        primary_color
                    } else {
                        34
                    };
                    self.styled(color, &mark.symbol().to_string().repeat(visible.len()));
                    if index == mark.last()
                        && !mark.message.is_empty()
                        && !crops[slot + 1..]
                            .iter()
                            .any(|other| other.visible(cells).is_some())
                    {
                        let message = escape(mark.message);
                        if visible.end + 1 + message.width() > width {
                            self.text.push_str(&marker_row);
                        } else {
                            self.text.push(' ');
                        }
                        self.text.push_str(&message);
                    }
                }
            }
        }
        Some(())
    }
}
