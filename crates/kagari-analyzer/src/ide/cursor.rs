//! Token lookup and enclosing context for cursor queries on the retained parse.

use crate::file::FileQueries;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::hir::{ids::BodyOwner, item::function::FunctionKind};
use kagari_syntax::ast::visit::{LexicalToken, NodeRef};

/// Closures and async blocks share the selected named body's type table,
/// but each establishes its own suspension context.
pub(super) fn async_context(enclosing: &[NodeRef<'_>], file: &FileQueries<'_>) -> bool {
    for node in enclosing.iter().rev() {
        match node {
            NodeRef::ClosureExpr(closure) => return closure.is_async(),
            NodeRef::AsyncBlockExpr(_) => return true,
            NodeRef::FnDef(_)
            | NodeRef::MethodDef(_)
            | NodeRef::StaticDef(_)
            | NodeRef::ConstDef(_) => break,
            _ => {}
        }
    }
    let Some(BodyOwner::Function(id)) = file.body_owner() else {
        return false;
    };
    let function = &file.module.items().functions[id.index()];
    function.is_async && !matches!(function.kind, FunctionKind::TraitMethod(_))
}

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
