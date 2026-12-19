//! Synthetic HIR witnesses for semantic tests that cannot use authored syntax.

use crate::hir::{
    expr::{
        LoweredExpr,
        literal::{Literal, LiteralKind},
        ops::PrefixOp,
    },
    ids::{
        BlockId, BodyOwner, ExprId, FieldId, FieldOwner, FunctionId, HirOwner, LocalId, LoweringId,
        ParamId, PlaceId, StmtId,
    },
    nodes::{BodyRoot, HirNodes, storage::BodyBuilder},
    place::LoweredPlace,
    stmt::StmtKind,
};
use kagari_base::span::Span;

pub fn expr_id(arena: LoweringId, owner: HirOwner, slot: usize) -> ExprId {
    ExprId::new(arena, owner, slot)
}

pub fn field_id(arena: LoweringId, owner: FieldOwner, slot: usize) -> FieldId {
    FieldId::new(arena, owner, slot)
}

pub fn local_id(arena: LoweringId, owner: HirOwner, slot: usize) -> LocalId {
    LocalId::new(arena, owner, slot)
}

pub fn param_id(arena: LoweringId, owner: HirOwner, slot: usize) -> ParamId {
    ParamId::new(arena, owner, slot)
}

/// Adds deeply nested nodes beyond what can be expressed within parser budgets.
pub fn deep_completion_body(nodes: &mut HirNodes, expected: bool) -> (ExprId, PlaceId) {
    let mut body = BodyBuilder::new(nodes.arena(), BodyOwner::Function(FunctionId::new(0)));
    let span = Span::default();
    let root = body.reserve_block(span);
    let mut expr = if expected {
        body.alloc_expr(
            span,
            LoweredExpr::Literal(Literal {
                kind: LiteralKind::Bool,
                text: "true".into(),
            }),
        )
    } else {
        let returning = body.reserve_block(span);
        let jump = body.alloc_expr(span, LoweredExpr::Return(None));
        let stmt = body.alloc_stmt(span, StmtKind::Expr(jump));
        body.finish_block(returning, &[stmt], None);
        body.alloc_expr(span, LoweredExpr::Block(returning))
    };
    for depth in 0..20_000 {
        let kind = match depth % 3 {
            0 => LoweredExpr::Prefix {
                op: PrefixOp::Neg,
                expr,
            },
            1 => LoweredExpr::Tuple(smallvec::smallvec![expr]),
            _ => {
                let block = body.reserve_block(span);
                body.finish_block(block, &[], Some(expr));
                LoweredExpr::Block(block)
            }
        };
        expr = body.alloc_expr(span, kind);
    }
    let mut place = body.alloc_place(span, LoweredPlace::Expr(expr));
    for _ in 0..20_000 {
        place = body.alloc_place(
            span,
            LoweredPlace::Field {
                base: place,
                name: "field".into(),
            },
        );
    }
    body.finish_block(root, &[], Some(expr));
    nodes.finish_body(body, BodyRoot::Block(root));
    (expr, place)
}

/// Adds a small shared DAG that would take exponential time to walk as a tree.
pub fn shared_completion_body(nodes: &mut HirNodes) -> (ExprId, StmtId, BlockId) {
    let mut builder = BodyBuilder::new(nodes.arena(), BodyOwner::Function(FunctionId::new(0)));
    let span = Span::default();
    let root = builder.reserve_block(span);
    let mut expr = builder.alloc_expr(
        span,
        LoweredExpr::Literal(Literal {
            kind: LiteralKind::Bool,
            text: "true".into(),
        }),
    );
    // Expanding these shared edges instead of caching node facts would
    // require 2^48 leaf visits, despite only 49 expression nodes.
    for _ in 0..48 {
        expr = builder.alloc_expr(span, LoweredExpr::Tuple(smallvec::smallvec![expr, expr]));
    }
    let jump = builder.alloc_expr(span, LoweredExpr::Break(None));
    let breaking = builder.alloc_stmt(span, StmtKind::Expr(jump));
    let body = builder.reserve_block(span);
    builder.finish_block(body, &[breaking], None);
    let control = builder.alloc_expr(span, LoweredExpr::Loop { body });
    let looping = builder.alloc_stmt(span, StmtKind::Expr(control));
    builder.finish_block(root, &[looping], Some(expr));
    nodes.finish_body(builder, BodyRoot::Block(root));
    (expr, looping, body)
}
