use super::*;
use crate::compact::graph::{Binding, Graph, OptConfig};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    heap::ArrayKind,
    jit::{BlockParams, FieldLayout, FieldShape, JitSlot, NativeSsa, ScalarCondition},
    layout::storage::ArrayStorage,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn field(pc: usize, receiver: u32, transfer: Transfer) -> Op {
    Op::Field {
        pc,
        receiver,
        layout: FieldLayout {
            refs: 0,
            scalars: 1,
            ordinal: 0,
            shape: FieldShape::Cell,
        },
        transfer,
    }
}

fn branch(flag: u32, yes: usize, no: usize) -> Term {
    Term::Branch {
        condition: ScalarCondition::Truthy(flag),
        yes,
        no,
    }
}

fn jump(target: usize) -> Term {
    Term::Jump {
        target,
        kind: JumpKind::Forward,
    }
}

fn guarded() -> JitBody {
    let mut params = BlockParams::default();
    let mut joins = Vec::new();
    // The first test repeats the entry guard, but the next iteration uses
    // a different flag. The result on exit is the last completed read.
    params.push(&mut joins, &[0, 3], 7, [0, 1]);
    params.push(&mut joins, &[0, 3], 9, [2, 8]);
    let block = |instructions, terminator| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions,
        terminator,
    };
    let cell = SlotType::Cell(Ty::builtin(BuiltinType::I32));
    let mut body = JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![
            ValueType::Bool,
            ValueType::Bool,
            ValueType::I32,
            ValueType::U64,
            ValueType::I32,
        ],
        param_count: 4,
        refs: Box::new([
            cell.clone(),
            cell,
            SlotType::Value(Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))),
        ]),
        ref_count: 3,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            joins: joins.into(),
            homes: Box::new([
                Home::Scalar(0),
                Home::Scalar(1),
                Home::Scalar(2),
                Home::Scalar(3),
                Home::Root(0),
                Home::Root(1),
                Home::Root(2),
                Home::Scalar(0),
                Home::Scalar(4),
                Home::Scalar(2),
            ]),
            ..Default::default()
        },
        blocks: vec![
            block(vec![], branch(0, 1, 5)),
            block(vec![], branch(7, 2, 4)),
            block(vec![field(3, 4, Transfer::ReadScalar(8))], jump(3)),
            block(
                vec![],
                Term::Jump {
                    target: 1,
                    kind: JumpKind::BackEdge(6),
                },
            ),
            block(
                vec![],
                Term::Return {
                    pc: 7,
                    value: JitSlot::Scalar(9),
                },
            ),
            block(
                vec![],
                Term::Return {
                    pc: 8,
                    value: JitSlot::Scalar(2),
                },
            ),
        ],
    };
    body.blocks[1].parameters = params;
    body
}

fn optimize(body: &JitBody) -> JitBody {
    let input = [Some(body.clone())];
    let graph = Graph::optimized(
        &input,
        OptConfig::default(),
        Binding::Rebindable,
        &CancellationToken::default(),
    )
    .unwrap();
    graph.bodies()[0].clone().unwrap()
}

#[test]
fn first_iteration_guard_moves_only_to_the_entered_edge() {
    let body = guarded();
    let result = optimize(&body);
    assert_eq!(result.blocks[0].terminator, branch(0, 6, 5));
    assert!(result.blocks[0].instructions.is_empty());
    assert_eq!(result.blocks[6].instructions, body.blocks[2].instructions);
    assert_eq!(result.blocks[6].terminator, jump(1));
    assert!(result.blocks[2].instructions.is_empty());
    assert_eq!(result.blocks[3..6], body.blocks[3..]);
    let join = result.blocks[1].parameters.get(&result.ssa.joins).unwrap();
    assert!(join.inputs(6).unwrap().eq([(7, 0), (9, 2)]));
    assert!(join.inputs(3).unwrap().eq([(7, 1), (9, 8)]));
}

#[test]
fn unconditional_prefix_uses_the_existing_preheader() {
    let mut body = guarded();
    body.blocks.pop();
    body.blocks[0].terminator = jump(1);
    body.blocks[1].terminator = jump(2);
    body.blocks[2].terminator = branch(1, 3, 4);
    let result = optimize(&body);
    assert_eq!(result.blocks.len(), body.blocks.len());
    assert_eq!(result.blocks[0].instructions, body.blocks[2].instructions);
    assert!(result.blocks[2].instructions.is_empty());
    assert_eq!(result.blocks[2].terminator, body.blocks[2].terminator);
    assert_eq!(result.ssa.joins, body.ssa.joins);
}

#[test]
fn receiver_defined_inside_the_loop_is_not_available_at_entry() {
    let mut body = guarded();
    let mut refs = body.refs.into_vec();
    refs.push(refs[0].clone());
    body.refs = refs.into();
    body.ssa.homes = [body.ssa.homes.as_ref(), &[Home::Root(3)]].concat().into();
    body.blocks[1]
        .instructions
        .push(Op::CopyRoot { dst: 10, src: 4 });
    body.blocks[2].instructions[0] = field(3, 10, Transfer::ReadScalar(8));
    assert_eq!(optimize(&body), body);
}

#[test]
fn zero_trip_and_early_exit_do_not_speculate_body_reads() {
    let mut body = guarded();
    body.blocks[0].terminator = branch(1, 1, 5);
    assert_eq!(optimize(&body), body);
    body.blocks[0].terminator = branch(0, 5, 1);
    assert_eq!(optimize(&body), body);
    body.blocks[0].terminator = branch(0, 1, 5);
    body.blocks[3].instructions = mem::take(&mut body.blocks[2].instructions);
    body.blocks[2].terminator = branch(1, 3, 4);
    assert_eq!(optimize(&body), body);
}

#[test]
fn latch_write_through_another_parameter_blocks_motion() {
    let mut body = guarded();
    body.blocks[3]
        .instructions
        .push(field(5, 5, Transfer::WriteScalar(2)));
    assert_eq!(optimize(&body), body);
}

#[test]
fn bounds_fault_stays_after_the_guard_and_before_the_read() {
    let mut body = guarded();
    body.ssa.homes = [body.ssa.homes.as_ref(), &[Home::Scalar(4)]]
        .concat()
        .into();
    body.blocks[2].instructions.insert(
        0,
        Op::Array {
            pc: 2,
            receiver: 6,
            index: 3,
            storage: ArrayStorage::plain(ArrayKind::I32),
            transfer: Transfer::ReadScalar(10),
        },
    );
    assert_eq!(optimize(&body), body);
    body.blocks[1].instructions = mem::take(&mut body.blocks[2].instructions);
    assert_eq!(optimize(&body), body);
}
