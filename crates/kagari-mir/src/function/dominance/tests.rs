use super::BlockDominance;
use crate::{
    function::BasicBlock,
    ids::{BlockId, TempId},
    instruction::{MirValue, Terminator},
};
use kagari_exec::abi::representation::ValueType;
use std::convert::Infallible;

fn block(terminator: Terminator) -> BasicBlock {
    BasicBlock {
        parameters: vec![],
        edge_arguments: Default::default(),
        instructions: vec![],
        instruction_spans: vec![],
        instruction_scopes: vec![],
        terminator: Some(terminator),
        terminator_span: None,
        terminator_scope: None,
    }
}

#[test]
fn revisits_irreducible_edges_and_ignores_dead_sources_for_dominance() {
    let id = BlockId::new;
    let jump = |to| block(Terminator::Jump(id(to)));
    let branch = |yes, no| {
        block(Terminator::Branch {
            cond: MirValue {
                temp: TempId::new(0),
                ty: ValueType::Bool,
            },
            then_block: id(yes),
            else_block: id(no),
        })
    };
    // Entry reaches distinct sides of 4 <-> 1 via 2 and 0. The first
    // RPO sweep sees 2 -> 4 before the bypass 0 -> 1 -> 4 is solved.
    let blocks = [
        jump(1),
        branch(4, 3),
        jump(4),
        block(Terminator::Return(None)),
        branch(1, 1),
        branch(2, 0),
        jump(3),
    ];
    let tree = BlockDominance::compute(id(5), &blocks, |_| Ok::<_, Infallible>(())).unwrap();
    assert_eq!(tree.rpo(), &[5, 0, 2, 4, 1, 3].map(id));
    assert_eq!(
        [0, 1, 2, 3, 4, 5, 6].map(|n| tree.idom(id(n))),
        [Some(5), Some(5), Some(5), Some(1), Some(5), None, None].map(|n| n.map(id))
    );
    assert_eq!(tree.children(id(5)), &[0, 2, 4, 1].map(id));
    assert_eq!(tree.children(id(1)), &[id(3)]);
    assert_eq!(
        tree.predecessors(id(1)),
        &[(id(0), 0), (id(4), 0), (id(4), 1)]
    );
    assert_eq!(tree.predecessors(id(3)), &[(id(1), 1), (id(6), 0)]);
}
