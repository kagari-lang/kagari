//! Removing a local requires one resolved use and an intact join on both sides.

use super::{Change, Operation, Origin, Site, binding_operand, binding_type, evaluation};
use crate::{
    file::FileFacts,
    ide::{cursor, imports::SourceEdit},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::{
    ids::{BodyOwner, ExprId, LocalId},
    nodes::BodyRoot,
};
use kagari_sema::resolver::resolved::ResolvedName;

use kagari_syntax::{
    ast::{
        borrow::{Ast, AstNode},
        expr::BlockExpr,
        stmt::BindingStmt,
        views::ExprView,
        visit::NodeRef,
    },
    token::TokenKind,
};

pub(super) struct Declaration<'a> {
    pub(super) index: usize,
    pub(super) binding: Ast<'a, BindingStmt>,
    pub(super) after_block: bool,
}

/// A caret can touch either edge of a name, never skip trivia to find one.
pub(super) fn name(block: Ast<'_, BlockExpr>, selection: Span) -> Option<Span> {
    let body = NodeRef::BlockExpr(block);
    let at = cursor::first_at_or_after(body, selection.start);
    for index in [Some(at), at.checked_sub(1)].into_iter().flatten() {
        let Some(token) = body.tokens().nth(index) else {
            continue;
        };
        let span = token.span();
        if token.lexical_kind() == TokenKind::Ident
            && (selection == span
                || selection.start == selection.end
                    && (span.start..=span.end).contains(&selection.start))
        {
            return Some(span);
        }
    }
    None
}

/// Closure bodies, shorthand, interpolation holes and indices have expression
/// slots in this same owner. A place root is separate and never substitutable.
/// Named functions and statics have their own non-capturing owners.
pub(super) fn sole_read(
    facts: FileFacts<'_>,
    owner: BodyOwner,
    local: LocalId,
    cancel: &CancellationToken,
) -> Option<ExprId> {
    let nodes = &facts.lowered.module.nodes;
    let target = ResolvedName::Local(local);
    let mut read = None;
    for (id, _) in nodes.body_expression_sites(owner) {
        cancel.check().ok()?;
        if facts.names.expr_resolution(id).as_ref() == Some(&target) && read.replace(id).is_some() {
            return None;
        }
    }
    for (id, _) in nodes.body_place_sites(owner) {
        cancel.check().ok()?;
        if facts.names.place_resolution(id).as_ref() == Some(&target) {
            return None;
        }
    }
    read
}

impl Declaration<'_> {
    pub(super) fn plan<'a>(
        &'a self,
        site: &Site<'a>,
        facts: FileFacts<'_>,
        owner: BodyOwner,
        consumer: (ExprView<'a>, ExprId),
        cancel: &CancellationToken,
    ) -> Option<Change<'a>> {
        let hir = &facts.lowered.module;
        let BodyRoot::Block(root) = hir.nodes.body_root(owner)? else {
            return None;
        };
        let stmt = hir.block(root).statements().nth(self.index)?;
        if hir.stmt_span(stmt) != self.binding.body_span() {
            return None;
        }
        let (local, value, initializer) = binding_operand(facts, stmt, self.binding)?;
        let binding = facts
            .declarations
            .target(ResolvedName::Local(local))?
            .origin;
        let read = sole_read(facts, owner, local, cancel)?;
        let span = hir.expr_span(read);
        if site.selection != binding.range && site.selection != span {
            return None;
        }
        let ty = binding_type(facts, local, initializer, read)?;
        let path = evaluation::path(
            facts,
            consumer,
            span,
            Operation::Inline,
            site.limits,
            cancel,
        )?;
        if path.id != read || !matches!(path.expr, ExprView::PathExpr(_)) {
            return None;
        }

        // Even a newline cannot separate a preceding block from a new infix
        // operator. Preserve both that join and the immediate parent's binding power.
        let anchor = site.anchor.body_span();
        let group = match value {
            ExprView::ParenExpr(_) => false,
            _ if self.after_block && span.start == anchor.start => true,
            ExprView::BinaryExpr(binary) => {
                binary.operator()?.precedence() < path.precedence.unwrap_or(0)
            }
            ExprView::PrefixExpr(_) | ExprView::CastExpr(_) => path.precedence == Some(u8::MAX),
            _ => false,
        };
        let mut limits = path.limits;
        if group {
            limits.max_nesting = limits.max_nesting.saturating_sub(3);
            limits.max_tree_depth = limits.max_tree_depth.saturating_sub(2);
        }

        let expression = value.body_span();
        let text = self.binding.source().text();
        let original = text.get(expression.start..expression.end)?;
        let replacement = if group {
            format!("({original})")
        } else {
            original.to_owned()
        };
        Some(Change {
            path,
            value: (value, initializer),
            limits,
            binding: Some((Origin(binding), span.start..span.end, ty)),
            edits: vec![
                SourceEdit {
                    span: deletion(text, self.binding.body_span(), anchor.start)?,
                    text: String::new(),
                },
                SourceEdit {
                    span,
                    text: replacement,
                },
            ],
        })
    }
}

/// Remove a standalone declaration line without stealing the consumer's
/// indentation. On a shared line keep the delimiter and preceding spacing.
fn deletion(text: &str, declaration: Span, next: usize) -> Option<Span> {
    let gap = text.get(declaration.end..next)?;
    if !gap.trim().is_empty() {
        return None;
    }
    let prefix = text.get(..declaration.start)?;
    let start = prefix.rfind('\n').map_or(0, |at| at + 1);
    if let Some(newline) = gap.find('\n') {
        if prefix[start..].trim().is_empty() {
            return Some(Span::new(start, declaration.end + newline + 1));
        }
        return Some(declaration);
    }
    Some(Span::new(declaration.start, next))
}
