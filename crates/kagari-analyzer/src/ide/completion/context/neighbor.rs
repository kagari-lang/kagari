//! Evidence for a distinct list entry after the edit, independent of layout.

use super::{CompletionSite, Cursor, NameRole, SiteKind};
use crate::ide::cursor::first_at_or_after;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_syntax::{
    ast::{views::ExprView, visit::NodeRef},
    token::TokenKind,
};

#[derive(Clone, Copy)]
pub(super) enum Neighbor {
    Unknown,
    Sibling,
    BracedBinding,
    OperandWithBody,
    Assignment,
    Call,
}

impl CompletionSite<'_> {
    pub(in crate::ide::completion) fn sibling(&self, head: &str) -> bool {
        match self.neighbor {
            Neighbor::Unknown => false,
            // A bare assignment can supply the rest of a binding, and a
            // parenthesized argument list can already be a signature.
            Neighbor::Assignment => !matches!(head, "val" | "var"),
            Neighbor::Call => head != "fn",
            // `i val x = source {};` can recover the body as a literal.
            Neighbor::BracedBinding => !matches!(head, "if" | "while"),
            Neighbor::OperandWithBody => !matches!(head, "if" | "while" | "match"),
            Neighbor::Sibling => true,
        }
    }
}

pub(super) fn classify(
    cursor: &Cursor<'_>,
    kind: &SiteKind<'_>,
    right: &[NodeRef<'_>],
    focus: Option<Span>,
    cancel: &CancellationToken,
) -> Result<Neighbor, Cancelled> {
    let (SiteKind::Names(role), Some(focus)) = (kind, focus) else {
        return Ok(Neighbor::Unknown);
    };
    let statement = matches!(role, NameRole::Statement | NameRole::AfterIf);
    if !statement
        && !matches!(role, NameRole::Keywords(words) if words.contains(&"fn") || words.contains(&"val"))
    {
        return Ok(Neighbor::Unknown);
    }
    // Only lists which also contain the *gap* can supply siblings. Ignore
    // lists introduced by the replaced head or the right fragment itself.
    let index = right.iter().rposition(|node| {
        (node.body_span().start < cursor.replacement.start
            || matches!(node, NodeRef::ModuleBody(body) if body.data().open.is_none()))
            && matches!(
                node,
                NodeRef::ModuleBody(_)
                    | NodeRef::BlockExpr(_)
                    | NodeRef::TraitDef(_)
                    | NodeRef::ImplBlock(_)
                    | NodeRef::FieldList(_)
            )
    });
    let Some(index) = index else {
        return Ok(Neighbor::Unknown);
    };
    let list = right[index];
    let child = right
        .get(index + 1)
        .copied()
        .filter(|node| node.body_span().start == focus.start);
    let neighbor = match (list, child) {
        (NodeRef::FieldList(_), Some(NodeRef::Field(field)))
            if field.data().binding.as_ref().is_some() =>
        {
            Neighbor::Sibling
        }
        (NodeRef::FieldList(_), _) => Neighbor::Unknown,
        (_, Some(node))
            if node.declaration_name().is_some()
                || matches!(node, NodeRef::UseDecl(_) | NodeRef::ImplBlock(_)) =>
        {
            Neighbor::Sibling
        }
        // `fn fn next()` may put the second fn in the first parameter
        // list. A named fn is not a function type or a signature suffix.
        (_, _) if cursor.following == Some(TokenKind::FnKw) => {
            if named_function(list, focus.end, cancel)? {
                Neighbor::Sibling
            } else {
                Neighbor::Unknown
            }
        }
        (NodeRef::BlockExpr(_), Some(NodeRef::BindingStmt(binding)))
            if statement && binding.data().terminator.as_ref().is_some() =>
        {
            // In `i val true = flag { work(); }` recovery can parse a call
            // on an unclosed literal and give its semicolon to the binding.
            if !balanced(NodeRef::BindingStmt(binding), cancel)? {
                Neighbor::Unknown
            } else if binding.is_val() && ends_in_literal(binding.initializer(), cancel)? {
                Neighbor::BracedBinding
            } else {
                Neighbor::Sibling
            }
        }
        (NodeRef::BlockExpr(_), Some(NodeRef::AssignStmt(assign)))
            if statement && assign.data().terminator.as_ref().is_some() =>
        {
            Neighbor::Assignment
        }
        (NodeRef::BlockExpr(_), Some(NodeRef::ExprStmt(stmt))) if statement => {
            match (stmt.expr(), &stmt.data().terminator) {
                (_, Some(semi)) if semi.as_ref().is_none() => Neighbor::Unknown,
                // A block-like expression ends a statement without `;`, but
                // under a proposed conditional head it can own the next body.
                (_, None) if has_body(list, NodeRef::ExprStmt(stmt).body_span().end, cancel)? => {
                    Neighbor::OperandWithBody
                }
                (Some(ExprView::CallExpr(call)), _) if call.data().close.as_ref().is_some() => {
                    Neighbor::Call
                }
                (
                    Some(
                        ExprView::ReturnExpr(_)
                        | ExprView::BreakExpr(_)
                        | ExprView::ContinueExpr(_),
                    ),
                    _,
                )
                | (_, None) => Neighbor::Sibling,
                _ => Neighbor::Unknown,
            }
        }
        (NodeRef::BlockExpr(_), _) if statement && cursor.following == Some(TokenKind::Ident) => {
            if call_statement(list, focus.end, cancel)? {
                Neighbor::Call
            } else {
                Neighbor::Unknown
            }
        }
        _ => Neighbor::Unknown,
    };
    Ok(neighbor)
}

/// A condition disables struct literals through undelimited operands. Follow
/// only the right edge: a literal inside a call or grouping keeps its braces.
fn ends_in_literal(
    mut expr: Option<ExprView<'_>>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    while let Some(current) = expr {
        cancel.check()?;
        expr = match current {
            ExprView::StructExpr(_) => return Ok(true),
            ExprView::PrefixExpr(prefix) => prefix.expr(),
            ExprView::BinaryExpr(binary) => binary.rhs(),
            ExprView::RangeExpr(range) => range.end(),
            ExprView::ClosureExpr(closure) => closure.body(),
            ExprView::ReturnExpr(jump) => jump.expr(),
            ExprView::BreakExpr(jump) => jump.expr(),
            _ => break,
        };
    }
    Ok(false)
}

fn has_body(
    list: NodeRef<'_>,
    start: usize,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    for token in list.tokens().skip(first_at_or_after(list, start)) {
        cancel.check()?;
        if !token.lexical_kind().is_trivia() {
            return Ok(token.lexical_kind() == TokenKind::LBrace);
        }
    }
    Ok(false)
}

fn balanced(node: NodeRef<'_>, cancel: &CancellationToken) -> Result<bool, Cancelled> {
    let mut closes = Vec::new();
    for token in node.tokens() {
        cancel.check()?;
        if !track_delimiter(&mut closes, token.lexical_kind()) {
            return Ok(false);
        }
    }
    Ok(closes.is_empty())
}

fn track_delimiter(closes: &mut Vec<TokenKind>, kind: TokenKind) -> bool {
    match kind {
        TokenKind::LParen => closes.push(TokenKind::RParen),
        TokenKind::LBracket => closes.push(TokenKind::RBracket),
        TokenKind::LBrace => closes.push(TokenKind::RBrace),
        TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
            return closes.pop() == Some(kind);
        }
        _ => {}
    }
    true
}

fn named_function(
    list: NodeRef<'_>,
    start: usize,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let mut name = false;
    for token in list.tokens().skip(first_at_or_after(list, start)) {
        cancel.check()?;
        match token.lexical_kind() {
            kind if kind.is_trivia() => continue,
            TokenKind::Ident if !name => name = true,
            TokenKind::LParen | TokenKind::Lt if name => return Ok(true),
            _ => break,
        }
    }
    Ok(false)
}

/// A call can be recovered as the pattern of `for`, even with a missing
/// `in`. Require a balanced call followed by its own terminator, not just
/// a semicolon somewhere inside an argument or a later statement.
fn call_statement(
    list: NodeRef<'_>,
    start: usize,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let mut closes = Vec::new();
    let mut call = false;
    let mut member = false;
    for token in list.tokens().skip(first_at_or_after(list, start)) {
        cancel.check()?;
        let kind = token.lexical_kind();
        if kind.is_trivia() {
            continue;
        }
        if closes.is_empty() {
            if member {
                if kind != TokenKind::Ident {
                    return Ok(false);
                }
                member = false;
                continue;
            }
            match kind {
                TokenKind::LParen => call = true,
                TokenKind::Dot | TokenKind::ColonColon => {
                    member = true;
                    continue;
                }
                TokenKind::Semi => return Ok(call),
                _ => return Ok(false),
            }
        }
        if !track_delimiter(&mut closes, kind) {
            return Ok(false);
        }
    }
    Ok(false)
}
