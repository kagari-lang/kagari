//! Token lookup and enclosing context for cursor queries on the retained parse.

use crate::file::FileQueries;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::hir::{ids::BodyOwner, item::function::FunctionKind};
use kagari_sema::db::ModuleView;
use kagari_syntax::{
    ast::visit::{LexicalToken, NodeRef},
    parser::ParseLimits,
};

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

/// Reserve parser headroom for edits during the existing syntax traversal,
/// including nesting consumed by an inline module outside this syntax root.
pub(super) fn limits(module: ModuleView<'_>) -> ParseLimits {
    let mut limits = module.syntax().physical_parse().options().limits;
    if module.source().inline_range().is_some() {
        // External module path segments cost nothing in this parse. Counting
        // them too is a safe upper bound on the number of inline parents.
        let ancestors = module.identity().path_len();
        limits.max_nesting = limits.max_nesting.saturating_sub(ancestors);
        limits.max_tree_depth = limits
            .max_tree_depth
            .saturating_sub(ancestors.saturating_mul(2));
    }
    limits
}

/// Reserve the arm list, payload rest and TODO call under a match expression.
pub(super) fn match_arms_fit(limits: ParseLimits) -> bool {
    limits.max_nesting >= 4 && limits.max_tree_depth >= 12
}

pub(super) fn inside(mut limits: ParseLimits, node: NodeRef<'_>) -> ParseLimits {
    // A surrounding expression may enter the expression, prefix and
    // block/if guards. Account for its syntax wrapper as well as the node.
    if node.expression().is_some() {
        limits.max_nesting = limits.max_nesting.saturating_sub(3);
    }
    limits.max_tree_depth = limits.max_tree_depth.saturating_sub(2);
    limits
}

/// Visit the path covering the selection from the root inwards. Child
/// ranges can be equal, so the caller selects a grammar role as well.
pub(super) fn covering<'a, T>(
    mut node: NodeRef<'a>,
    selection: Span,
    mut limits: ParseLimits,
    cancel: &CancellationToken,
    select: impl Fn(NodeRef<'a>, ParseLimits) -> Option<T>,
) -> Result<Option<T>, Cancelled> {
    loop {
        cancel.check()?;
        limits = inside(limits, node);
        if let Some(value) = select(node, limits) {
            return Ok(Some(value));
        }
        let mut found = None;
        for child in node.children() {
            cancel.check()?;
            let span = child.body_span();
            if span.start <= selection.start && selection.end <= span.end {
                found = Some(child);
                break;
            }
        }
        let Some(child) = found else { return Ok(None) };
        node = child;
    }
}
