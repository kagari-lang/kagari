//! Source attribution of lowered records.

use kagari_common::span::Span;

/// Attribution within the matching lowering and source revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeOrigin {
    /// Byte range in the lowering's source, including synthetic recovery anchors.
    Source(Span),
}

impl NodeOrigin {
    /// Returns the source range carried by lowering, including recovery anchors.
    pub fn source_span(self) -> Option<Span> {
        Some(self.diagnostic_span())
    }

    /// Uses a precise name range for a diagnostic when the source supplied one.
    pub fn diagnostic_name(self, name: Option<Span>) -> Span {
        name.unwrap_or_else(|| self.diagnostic_span())
    }

    /// Returns the byte anchor for diagnostics on the matching source.
    pub fn diagnostic_span(self) -> Span {
        let Self::Source(span) = self;
        span
    }
}
