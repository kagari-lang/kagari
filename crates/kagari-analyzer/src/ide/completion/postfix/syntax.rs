//! Recover the suffix, never a larger expression or a missing block delimiter.

use super::Boundary;
use crate::{
    file::FileQueries,
    ide::{completion::context::CompletionSite, cursor},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::{
    ids::{BlockId, BodyOwner},
    nodes::BodyRoot,
};
use kagari_source::diagnostic::DiagnosticKind;
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        views::{ExprView, StmtView},
        visit::NodeRef,
    },
    token::TokenKind,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

pub(super) struct Site {
    pub(super) operand: Span,
    pub(super) field: Span,
    pub(super) boundary: Boundary,
    pub(super) recovery: Recovery,
    pub(super) suffix: Span,
    pub(super) direct: Option<BlockId>,
    pub(super) statement_context: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Recovery {
    Field,
    If,
    Binding(Span),
    Return,
    For,
    Match,
}

pub(super) fn operand(
    site: &CompletionSite<'_>,
    file: &FileQueries<'_>,
    cancel: &CancellationToken,
) -> Option<Site> {
    let suffix = site.replacement;
    let dot = site.previous?.span();
    if dot.end != suffix.start
        || suffix.end - suffix.start != site.prefix.len()
        || !matches!(site.following, Some(TokenKind::Semi | TokenKind::RBrace))
    {
        return None;
    }
    let index = site
        .enclosing
        .iter()
        .rposition(|n| matches!(n, NodeRef::BlockExpr(_)))?;
    let NodeRef::BlockExpr(block) = site.enclosing[index] else {
        return None;
    };
    block.data().close.as_ref()?;
    let body = NodeRef::BlockExpr(block);
    let mut following = body
        .tokens()
        .skip(cursor::first_at_or_after(body, suffix.end));
    let delimiter = loop {
        cancel.check().ok()?;
        let token = following.next()?;
        if !token.lexical_kind().is_trivia() {
            break token;
        }
    };
    let end = delimiter.span();
    let boundary = match delimiter.lexical_kind() {
        TokenKind::Semi => Boundary::Statement { semicolon: end },
        TokenKind::RBrace if end.end == block.body_span().end => Boundary::Tail { close: end },
        _ => return None,
    };

    // `x.if;` is two siblings: an unterminated `x.` and an empty `if;`.
    // `x.i;` and `x.;` have just one. The last sibling must actually own
    // the physical semicolon or be the tail of this exact block.
    let keyword = matches!(
        site.prefix,
        "if" | "val" | "var" | "return" | "for" | "match"
    );
    let mut statements = block
        .statements()
        .skip_while(|s| cancel.check().is_ok() && s.body_span().end <= dot.start);
    let expression = |stmt| match stmt {
        Some(StmtView::ExprStmt(stmt)) => Some((stmt.expr()?, Some(stmt))),
        None => Some((block.tail_expr()?, None)),
        _ => None,
    };
    let (ExprView::FieldExpr(field), statement) = expression(statements.next())? else {
        return None;
    };
    let operand = field.receiver()?.body_span();
    let span = field.body_span();
    if operand.start != span.start
        || operand.end != dot.start
        || span.end != if keyword { dot.end } else { suffix.end }
        || block
            .source()
            .text()
            .get(operand.start..operand.end)?
            .contains(['\r', '\n'])
    {
        return None;
    }
    let (_, before) =
        cursor::previous_token(body, cursor::first_at_or_after(body, operand.start), cancel)
            .ok()??;
    if !matches!(
        before.lexical_kind(),
        TokenKind::LBrace | TokenKind::Semi | TokenKind::RBrace
    ) {
        return None;
    }
    let (recovery, statement) = if keyword {
        statement?;
        let sibling = statements.next();
        if let Some(StmtView::BindingStmt(binding)) = sibling {
            let span = binding.body_span();
            let terminated = binding.data().terminator.as_ref().is_some();
            if !matches!(site.prefix, "val" | "var")
                || span.start != suffix.start
                || span.end != if terminated { end.end } else { suffix.end }
                || terminated != matches!(boundary, Boundary::Statement { .. })
                || binding.data().pattern.as_ref().is_some()
                || binding.data().initializer.is_some()
            {
                return None;
            }
            (Recovery::Binding(span), None)
        } else {
            let (expr, owner) = expression(sibling)?;
            if expr.body_span() != suffix {
                return None;
            }
            let recovery = match expr {
                ExprView::IfExpr(branch) if branch.then_branch().is_none() => Recovery::If,
                ExprView::ReturnExpr(ret) if ret.data().value.is_none() => Recovery::Return,
                // `match;` has a missing subject and a zero-width arm list.
                // A recovered list that swallowed the block's `}` is not ours.
                ExprView::MatchExpr(expr)
                    if matches!(boundary, Boundary::Statement { .. })
                        && expr.data().scrutinee.as_ref().is_none()
                        && expr.arms().body_span() == Span::new(end.start, end.start)
                        && expr.arms().data().open.as_ref().is_none()
                        && expr.arms().data().close.as_ref().is_none() =>
                {
                    Recovery::Match
                }
                ExprView::ForExpr(expr)
                    if expr.body().is_none() && expr.data().iterable.as_ref().is_none() =>
                {
                    Recovery::For
                }
                _ => return None,
            };
            (recovery, owner)
        }
    } else {
        (Recovery::Field, statement)
    };
    if !matches!(recovery, Recovery::Binding(_)) {
        match (boundary, statement) {
            (Boundary::Statement { .. }, Some(stmt)) if stmt.body_span().end == end.end => {
                stmt.data().terminator.as_ref()?.as_ref()?;
            }
            (Boundary::Tail { .. }, None) => {}
            _ => return None,
        }
    }

    let statement_context = matches!(boundary, Boundary::Statement { .. })
        || unit_tail(file, &site.enclosing[..index], block.body_span())?;
    let direct = if "return".starts_with(site.prefix)
        && statements.next().is_none()
        && (statement.is_none() || block.tail_expr().is_none())
        && let owner @ BodyOwner::Function(function) = file.body_owner()?
        && !file.module.items().functions[function.index()].is_async
        && let BodyRoot::Block(root) = file.facts().lowered.module.nodes.body_root(owner)?
        && file.facts().lowered.module.block_span(root) == block.body_span()
    {
        Some(root)
    } else {
        None
    };
    if !statement_context && direct.is_none() {
        return None;
    }
    let callable = site.enclosing[..index]
        .iter()
        .rev()
        .find(|node| matches!(node, NodeRef::FnDef(_) | NodeRef::MethodDef(_)))?
        .body_span();
    for diagnostic in file.module.syntax().physical_parse().diagnostics().iter() {
        cancel.check().ok()?;
        let at = diagnostic.span?;
        if at.end <= callable.start || callable.end <= at.start {
            continue;
        }
        let local = match diagnostic.kind {
            DiagnosticKind::ExpectedFieldName if site.prefix.is_empty() => at == end,
            DiagnosticKind::ExpectedMatchPattern if at == end => {
                matches!(
                    recovery,
                    Recovery::Binding(_) | Recovery::For | Recovery::Match
                )
            }
            DiagnosticKind::UnexpectedToken if at == end => recovery == Recovery::For,
            DiagnosticKind::ExpectedStatementTerminator if at == end => {
                matches!(recovery, Recovery::Binding(_))
            }
            DiagnosticKind::ExpectedFieldName | DiagnosticKind::ExpectedStatementTerminator => {
                keyword && at == suffix
            }
            DiagnosticKind::ExpectedMatchBodyStart
            | DiagnosticKind::ExpectedMatchArmArrow
            | DiagnosticKind::ExpectedBlockEnd => recovery == Recovery::Match && at == end,
            DiagnosticKind::ExpectedExpression => {
                matches!(recovery, Recovery::If | Recovery::For | Recovery::Match) && at == end
            }
            DiagnosticKind::ExpectedFunctionBodyStart => {
                matches!(recovery, Recovery::If | Recovery::For) && at == end
            }
            _ => false,
        };
        if !local {
            return None;
        }
    }
    Some(Site {
        operand,
        field: span,
        boundary,
        recovery,
        suffix,
        direct,
        statement_context,
    })
}

fn unit_tail(file: &FileQueries<'_>, parents: &[NodeRef<'_>], block: Span) -> Option<bool> {
    let owner @ BodyOwner::Function(function) = file.body_owner()? else {
        return None;
    };
    let facts = file.facts();
    let hir = &facts.lowered.module;
    let BodyRoot::Block(root) = hir.nodes.body_root(owner)? else {
        return None;
    };
    if hir.block_span(root) == block {
        let result = &facts.typed.signatures().function(function)?.return_type;
        let result = if file.module.items().functions[function.index()].is_async {
            facts.declarations.future_output(result)?
        } else {
            result
        };
        return Some(*result == Ty::builtin(BuiltinType::Unit));
    }
    Some(match parents.last()? {
        NodeRef::WhileExpr(expr) => expr.body()?.body_span() == block,
        NodeRef::ForExpr(expr) => expr.body()?.body_span() == block,
        NodeRef::LoopExpr(expr) => expr.body()?.body_span() == block,
        NodeRef::IfExpr(expr) => {
            expr.then_branch()?.body_span() == block && expr.else_branch().is_none()
        }
        _ => false,
    })
}
