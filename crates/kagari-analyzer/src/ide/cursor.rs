//! Token lookup shared by caret-based queries on the retained parse.

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_syntax::ast::visit::{LexicalToken, NodeRef};

pub(super) fn first_at_or_after(body: NodeRef<'_>, offset: usize) -> usize {
    let (mut start, mut end) = (0, body.tokens().len());
    // nth is direct indexing into the retained lexical range.
    while start < end {
        let mid = start + (end - start) / 2;
        let token = body
            .tokens()
            .nth(mid)
            .expect("midpoint within retained tokens");
        if token.span().start < offset {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    start
}

pub(super) fn previous_token<'a>(
    body: NodeRef<'a>,
    before: usize,
    cancel: &CancellationToken,
) -> Result<Option<(usize, LexicalToken<'a>)>, Cancelled> {
    for index in (0..before).rev() {
        cancel.check()?;
        let token = body
            .tokens()
            .nth(index)
            .expect("index within retained tokens");
        if !token.lexical_kind().is_trivia() {
            return Ok(Some((index, token)));
        }
    }
    Ok(None)
}
