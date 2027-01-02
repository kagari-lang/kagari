//! Prove when an expression runs, independently of how it is typed. Never
//! descend through a branch, a deferred body, a place or a computed selector.

use super::Operation;
use crate::{file::FileFacts, ide::cursor};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::{
    expr::{
        ExprKind,
        literal::LiteralKind,
        ops::{BinaryOp, PrefixOp},
    },
    ids::ExprId,
};
use kagari_sema::{resolver::resolved::ResolvedName, typeck::table::CallTarget};
use kagari_syntax::{
    ast::{borrow::AstNode, views::ExprView},
    parser::ParseLimits,
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::ide::code_actions) enum Edge {
    Left,
    Right,
    Prefix,
    Cast,
    Receiver,
    Argument(usize),
    FieldValue,
    Element,
}

impl Edge {
    /// Replay the same evaluation slot in a new lowering, not a byte-offset
    /// approximation of the moved subexpression.
    pub(super) fn child(self, facts: FileFacts<'_>, id: ExprId) -> Option<ExprId> {
        match (self, facts.lowered.module.expr(id).kind) {
            (Self::Left, ExprKind::Binary { lhs, .. }) => Some(lhs),
            (Self::Right, ExprKind::Binary { rhs, .. }) => Some(rhs),
            (Self::Prefix, ExprKind::Prefix { expr, .. })
            | (Self::Cast, ExprKind::Cast { expr, .. }) => Some(expr),
            (
                Self::Receiver,
                ExprKind::Field { receiver, .. } | ExprKind::Index { receiver, .. },
            ) => Some(receiver),
            (Self::Receiver, ExprKind::Call { .. }) => {
                facts.typed.type_table().call_resolution(id)?.receiver
            }
            (Self::Argument(index), ExprKind::Call { args, .. }) => args.get(index),
            (Self::FieldValue, ExprKind::StructInit { fields, .. }) => Some(fields.get(0)?.value),
            (
                Self::Element,
                ExprKind::Tuple(items)
                | ExprKind::Array {
                    elements: items, ..
                },
            ) => items.get(0),
            _ => None,
        }
    }
}

pub(super) struct Path<'a> {
    pub(super) expr: ExprView<'a>,
    pub(super) id: ExprId,
    pub(super) edges: Vec<Edge>,
    pub(super) precedence: Option<u8>,
    pub(super) limits: ParseLimits,
}

/// Only extraction may pass a literal or a frozen scalar parameter. In
/// particular a field read is not pure just because its handle is immutable.
fn transparent(facts: FileFacts<'_>, id: ExprId) -> bool {
    let table = facts.typed.type_table();
    if table.interface_coercion(id).is_some()
        || table.callable_coercion(id).is_some()
        || table.call_resolution(id).is_some()
    {
        return false;
    }
    match facts.lowered.module.expr(id).kind {
        ExprKind::Literal(literal) => !matches!(literal.kind, LiteralKind::String),
        ExprKind::Name { .. } => matches!(facts.names.expr_resolution(id), Some(ResolvedName::Param(_)))
            && table.expr_type(id).is_some_and(|ty| matches!(ty.kind(), TyKind::Builtin(s) if s.number_type().is_some() || matches!(s, BuiltinType::Bool | BuiltinType::Char))),
        _ => false,
    }
}

pub(super) fn path<'a>(
    facts: FileFacts<'_>,
    (mut expr, mut id): (ExprView<'a>, ExprId),
    selection: Span,
    operation: Operation,
    mut limits: ParseLimits,
    cancel: &CancellationToken,
) -> Option<Path<'a>> {
    let hir = &facts.lowered.module;
    let mut edges = Vec::new();
    let mut precedence = None;
    limits.max_tree_depth = limits.max_tree_depth.checked_sub(4)?;
    limits.max_nesting = limits.max_nesting.saturating_sub(3);
    let covers = |span: Span| span.start <= selection.start && selection.end <= span.end;
    while expr.body_span() != selection {
        cancel.check().ok()?;
        if !covers(expr.body_span()) || edges.len() >= 256 {
            return None;
        }
        limits = cursor::inside(limits, expr.into());
        precedence = None;
        let (edge, next) = match (expr, hir.expr(id).kind) {
            (ExprView::ParenExpr(paren), _) => {
                expr = paren.expr()?;
                continue;
            }
            (ExprView::BinaryExpr(binary), ExprKind::Binary { lhs, op, .. }) => {
                if covers(binary.lhs()?.body_span()) {
                    precedence = Some(binary.operator()?.precedence());
                    (Edge::Left, binary.lhs()?)
                } else if operation == Operation::Extract
                    && !matches!(op, BinaryOp::AndAnd | BinaryOp::OrOr)
                    && transparent(facts, lhs)
                {
                    (Edge::Right, binary.rhs()?)
                } else {
                    return None;
                }
            }
            (ExprView::PrefixExpr(prefix), ExprKind::Prefix { op, expr }) => {
                if op == PrefixOp::Neg && matches!(hir.expr(expr).kind, ExprKind::Literal(_)) {
                    return None;
                }
                precedence = Some(u8::MAX);
                (Edge::Prefix, prefix.expr()?)
            }
            (ExprView::CastExpr(cast), _) => {
                precedence = Some(u8::MAX);
                (Edge::Cast, cast.expr()?)
            }
            (ExprView::FieldExpr(field), _) => {
                precedence = Some(u8::MAX);
                (Edge::Receiver, field.receiver()?)
            }
            (ExprView::IndexExpr(index), _) => {
                precedence = Some(u8::MAX);
                (Edge::Receiver, index.receiver()?)
            }
            (ExprView::CallExpr(call), ExprKind::Call { callee, args, .. }) => {
                let selected = facts.typed.type_table().call_resolution(id)?;
                if let Some(receiver) = selected.receiver {
                    let ExprView::FieldExpr(field) = call.callee()? else {
                        return None;
                    };
                    if matches!(selected.target, CallTarget::Value)
                        || !matches!(hir.expr(callee).kind, ExprKind::Field { receiver: base, .. } if base == receiver)
                    {
                        return None;
                    }
                    precedence = Some(u8::MAX);
                    (Edge::Receiver, field.receiver()?)
                } else {
                    if !matches!(
                        selected.target,
                        CallTarget::Function(_) | CallTarget::SourceFunction(_)
                    ) {
                        return None;
                    }
                    let mut chosen = None;
                    for (index, arg) in call.args().enumerate() {
                        cancel.check().ok()?;
                        if covers(arg.body_span()) {
                            chosen = Some((Edge::Argument(index), arg));
                            break;
                        }
                        if operation == Operation::Inline || !transparent(facts, args.get(index)?) {
                            return None;
                        }
                    }
                    chosen?
                }
            }
            (ExprView::StructExpr(value), _) => (
                Edge::FieldValue,
                value.field_list().fields().next()?.value()?,
            ),
            (ExprView::TupleExpr(tuple), _) => (Edge::Element, tuple.elements().next()?),
            (ExprView::ArrayExpr(array), _) => (Edge::Element, array.elements().next()?),
            _ => return None,
        };
        id = edge.child(facts, id)?;
        edges.push(edge);
        expr = next;
    }
    let mut inner = expr;
    while let ExprView::ParenExpr(paren) = inner {
        cancel.check().ok()?;
        inner = paren.expr()?;
    }
    (inner.body_span() == hir.expr_span(id)).then_some(Path {
        expr,
        id,
        edges,
        precedence,
        limits,
    })
}
