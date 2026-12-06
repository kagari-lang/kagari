//! Source ranges for a single frozen executable body.

use kagari_base::span::Span;

#[derive(Clone, Copy)]
pub(super) enum SpanKind {
    Expr,
    Stmt,
    Block,
    Place,
    Pattern,
    Type,
    Local,
}

/// Category-local slots parallel the payload rows. The directory, not the
/// payload, selects this map for a given lowering and owner.
#[derive(Debug)]
pub(super) struct BodySourceMap {
    spans: Box<[Span]>,
    starts: [u32; 6],
}

impl BodySourceMap {
    pub(super) fn new(categories: [&[Span]; 7]) -> Self {
        let mut starts = [0; 6];
        let mut spans = Vec::with_capacity(categories.iter().map(|rows| rows.len()).sum());
        for (index, rows) in categories.into_iter().enumerate() {
            if index != 0 {
                starts[index - 1] =
                    u32::try_from(spans.len()).expect("HIR body span capacity exhausted");
            }
            spans.extend_from_slice(rows);
        }
        Self {
            spans: spans.into_boxed_slice(),
            starts,
        }
    }

    pub(super) fn rows(&self, kind: SpanKind) -> &[Span] {
        let index = kind as usize;
        let start = if index == 0 {
            0
        } else {
            self.starts[index - 1] as usize
        };
        let end = self
            .starts
            .get(index)
            .map_or(self.spans.len(), |&offset| offset as usize);
        &self.spans[start..end]
    }

    pub(super) fn span(&self, kind: SpanKind, index: usize) -> Option<Span> {
        self.rows(kind).get(index).copied()
    }
}
