use crate::{
    hir::{expr::LoweredExpr, ids::BodyOwner, nodes::storage::BodyBuilder},
    lower::lower_module,
};
use kagari_source::source::SourceFile;

#[test]
#[should_panic(expected = "foreign or invalid HIR expression child: exprs")]
fn expression_storage_rejects_cross_body_edges_even_inside_the_same_arena() {
    let lowered = lower_module(&SourceFile::new(
        "edges.kgr",
        "fn first() -> i32 { 1 } fn second() -> i32 { 2 }",
    ));
    let first = lowered
        .module
        .function_body(lowered.module.headers.functions[0].id)
        .unwrap();
    let second = lowered
        .module
        .function_body(lowered.module.headers.functions[1].id)
        .unwrap();
    assert_eq!(first.arena(), second.arena());
    assert_ne!(first.owner(), second.owner());
    let other_expr = lowered.module.block(second).tail_expr().unwrap();
    let span = lowered.module.block_span(first);
    let mut builder = BodyBuilder::new(
        first.arena(),
        BodyOwner::Function(lowered.module.headers.functions[0].id),
    );
    let own_expr = builder.alloc_expr(span, LoweredExpr::Missing);
    assert_eq!(own_expr.index(), other_expr.index());
    builder.alloc_expr(span, LoweredExpr::Tuple(smallvec::smallvec![other_expr]));
}
