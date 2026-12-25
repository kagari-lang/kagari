//! Syntax-only folding and selection for one physical source snapshot.

mod folding;
mod selection;

#[cfg(test)]
mod tests;

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_syntax::parser::{ParseOptions, parse};

/// The source construct represented by a fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldKind {
    Region,
    Imports,
    Comment,
}

/// A multiline fold in UTF-8 bytes of the input snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fold {
    pub span: Span,
    pub kind: FoldKind,
}

/// Returns multiline syntax bodies, match arms, imports and comments in
/// source order. Adjacent complete imports of the same visibility form a
/// fold. Delimited folds leave both braces outside their span.
///
/// # Errors
///
/// Returns [`Cancelled`] if cancellation is observed.
pub fn folding_ranges(
    input: &SourceFile,
    cancel: &CancellationToken,
) -> Result<Vec<Fold>, Cancelled> {
    let parsed = parse(input, ParseOptions::default(), cancel)?;
    folding::collect(&parsed, cancel)
}

/// Returns one UTF-8 byte span chain per offset, in input order. The chain runs
/// from the token at the cursor (right-biased at token boundaries) through
/// strictly containing syntax to the whole physical document. EOF selects the
/// document itself; invalid byte offsets produce an empty chain.
///
/// # Errors
///
/// Returns [`Cancelled`] if cancellation is observed.
pub fn selection_ranges(
    input: &SourceFile,
    offsets: &[usize],
    cancel: &CancellationToken,
) -> Result<Vec<Vec<Span>>, Cancelled> {
    cancel.check()?;
    if offsets.is_empty() {
        return Ok(Vec::new());
    }
    let parsed = parse(input, ParseOptions::default(), cancel)?;
    selection::collect(&parsed, offsets, cancel)
}
