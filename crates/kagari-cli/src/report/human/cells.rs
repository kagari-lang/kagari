//! Byte, escaped-text and terminal-cell boundaries of whole grapheme clusters.

use super::escape_into;
use std::{fmt, ops::Range};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// Leave room for both ellipses and a complete escaped control near either edge.
pub(super) const MIN_CELLS: usize = 20;

struct Boundary {
    source: usize,
    rendered: usize,
    cell: usize,
}

pub(super) struct Line {
    text: String,
    boundaries: Vec<Boundary>,
}

impl Line {
    pub(super) fn new(source: &str) -> Self {
        let mut text = String::with_capacity(source.len());
        let mut boundaries = Vec::new();
        let mut cell = 0;
        for (offset, cluster) in source.grapheme_indices(true) {
            let rendered = text.len();
            boundaries.push(Boundary {
                source: offset,
                rendered,
                cell,
            });
            if cluster == "\t" {
                text.push_str(&"    "[..4 - cell % 4]);
            } else {
                escape_into(&mut text, cluster);
            }
            cell += text[rendered..].width();
        }
        boundaries.push(Boundary {
            source: source.len(),
            rendered: text.len(),
            cell,
        });
        Self { text, boundaries }
    }

    /// Round nonempty byte ranges out to whole clusters. A zero-width span
    /// (including EOF) still needs one cell on the marker row.
    pub(super) fn mark(&self, bytes: Range<usize>) -> Range<usize> {
        let first = self.boundaries.partition_point(|b| b.source <= bytes.start) - 1;
        let start = self.boundaries[first].cell;
        if bytes.is_empty() {
            return start..start + 1;
        }
        let last = self.boundaries.partition_point(|b| b.source < bytes.end);
        start..self.boundaries[last].cell.max(start + 1)
    }

    /// Keep nearby marks in one excerpt. For spans longer than a row, both
    /// ends matter; a very distant label gets its own crop of the same line.
    pub(super) fn crops(
        &self,
        marks: impl Iterator<Item = Range<usize>>,
        width: usize,
    ) -> Option<Vec<Crop<'_>>> {
        debug_assert!(width >= MIN_CELLS);
        let mut total = self.boundaries.last().unwrap().cell;
        let room = width - 2;
        let mut targets = Vec::new();
        for mark in marks {
            total = total.max(mark.end);
            if mark.len() > room {
                targets.push(mark.start..mark.start + 1);
                targets.push(mark.end - 1..mark.end);
            } else {
                targets.push(mark);
            }
        }
        if total <= width {
            return Some(vec![Crop {
                text: &self.text,
                cells: 0..total,
                left: false,
                right: false,
            }]);
        }
        if targets.is_empty() {
            targets.push(0..1);
        }
        targets.sort_unstable_by_key(|target| target.start);
        let mut groups: Vec<Range<usize>> = Vec::new();
        for target in targets {
            if let Some(group) = groups.last_mut()
                && target.end - group.start <= room
            {
                group.end = group.end.max(target.end);
            } else {
                groups.push(target);
            }
        }
        groups
            .into_iter()
            .map(|group| {
                let start = group
                    .start
                    .saturating_sub((room - group.len()) / 2)
                    .min(total - room);
                let end = start + room;
                let first = self.boundaries.partition_point(|b| b.cell < start);
                let last = self.boundaries.partition_point(|b| b.cell <= end) - 1;
                let from = &self.boundaries[first];
                let to = &self.boundaries[last];
                let limit = if end == total { total } else { to.cell };
                // An unbounded cluster (e.g. an Indic conjunct) can exceed a
                // whole row. The caller still has exact locations and messages.
                if first > last || from.cell > group.start || limit < group.end {
                    return None;
                }
                Some(Crop {
                    text: &self.text[from.rendered..to.rendered],
                    cells: from.cell..limit,
                    left: first > 0,
                    right: last + 1 < self.boundaries.len(),
                })
            })
            .collect()
    }
}

pub(super) struct Crop<'a> {
    text: &'a str,
    cells: Range<usize>,
    left: bool,
    right: bool,
}

impl Crop<'_> {
    pub(super) fn visible(&self, mark: &Range<usize>) -> Option<Range<usize>> {
        let start = mark.start.max(self.cells.start);
        let end = mark.end.min(self.cells.end);
        (start < end).then(|| {
            let offset = start - self.cells.start + usize::from(self.left);
            offset..offset + (end - start)
        })
    }
}

impl fmt::Display for Crop<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.left {
            f.write_str("…")?;
        }
        f.write_str(self.text)?;
        if self.right {
            f.write_str("…")?;
        }
        Ok(())
    }
}
