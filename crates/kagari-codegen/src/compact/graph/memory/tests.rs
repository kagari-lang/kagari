use super::*;
use crate::compact::graph::OptConfig;
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    jit::{
        CallSite, CallTarget, JitBlock, JitSlot, JumpKind, NativeSsa, ScalarCondition,
        ScalarTerminator as Term,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn read(pc: usize, receiver: u32, dst: u32) -> Op {
    Op::Field {
        pc,
        receiver,
        layout: FieldLayout {
            refs: 1,
            scalars: 0,
            ordinal: 0,
            shape: FieldShape::Tuple,
        },
        transfer: Transfer::ReadRoot(dst),
    }
}

fn diamond() -> JitBody {
    let text = Ty::builtin(BuiltinType::String);
    let pair = SlotType::Value(Ty::tuple(vec![text.clone()]));
    let block = |instructions, terminator| JitBlock {
        parameters: BlockParams::default(),
        staged_entry: 0,
        instructions,
        terminator,
    };
    let jump = || Term::Jump {
        target: 3,
        kind: JumpKind::Forward,
    };
    JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::Bool],
        param_count: 1,
        refs: Box::new([
            pair.clone(),
            pair.clone(),
            SlotType::Value(text.clone()),
            SlotType::Value(text),
            pair,
        ]),
        ref_count: 2,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([
                Home::Scalar(0),
                Home::Root(0),
                Home::Root(1),
                Home::Root(2),
                Home::Root(3),
                Home::Root(4),
            ]),
            ..Default::default()
        },
        blocks: vec![
            block(
                vec![read(0, 1, 3), Op::CopyRoot { dst: 5, src: 1 }],
                Term::Branch {
                    condition: ScalarCondition::Truthy(0),
                    yes: 1,
                    no: 2,
                },
            ),
            block(vec![], jump()),
            block(vec![], jump()),
            block(
                vec![read(4, 5, 4)],
                Term::Return {
                    pc: 5,
                    value: JitSlot::Root(4),
                },
            ),
        ],
    }
}

fn check(body: JitBody, forwarded: bool) {
    let cancel = CancellationToken::default();
    let input = [Some(body)];
    for binding in [Binding::Current, Binding::Rebindable] {
        let mut graph = Graph::new(&input, OptConfig::default(), &cancel).unwrap();
        graph.memory(binding, &cancel).unwrap();
        let result = graph.bodies()[0].as_ref().unwrap();
        if forwarded {
            assert_eq!(
                result.blocks[3].instructions,
                [Op::CopyRoot { dst: 4, src: 3 }]
            );
            assert!(graph.fallback(0).is_none());
        } else {
            assert_eq!(graph.bodies(), input);
        }
        assert!(graph.assumptions(0).next().is_none());
    }
}

#[test]
fn the_same_definition_and_home_must_reach_every_predecessor() {
    check(diamond(), true);
    let mut same = diamond();
    same.ssa.homes[4] = Home::Root(2);
    check(same, true);

    let mut other = diamond();
    other.blocks[0].instructions[1] = Op::CopyRoot { dst: 5, src: 2 };
    check(other, false);

    let mut bypass = diamond();
    let first = bypass.blocks[0].instructions.remove(0);
    bypass.blocks[1].instructions.push(first);
    check(bypass, false);

    let mut recycled = diamond();
    let mut homes = recycled.ssa.homes.to_vec();
    homes.push(Home::Root(2));
    recycled.ssa.homes = homes.into();
    recycled.blocks[2].instructions.push(read(2, 2, 6));
    check(recycled.clone(), false);
    let mut joins = Vec::new();
    recycled.blocks[3]
        .parameters
        .push(&mut joins, &[1, 2], 7, [3, 6]);
    recycled.ssa.joins = joins.into();
    let mut homes = recycled.ssa.homes.to_vec();
    homes.push(Home::Root(2));
    recycled.ssa.homes = homes.into();
    check(recycled, false);
}

#[test]
fn even_immutable_reads_stop_at_a_call_or_runtime_miss_on_one_arm() {
    for stop in [
        Op::Call(CallSite {
            pc: 2,
            target: CallTarget::Current(0),
            self_tail: false,
            args: Default::default(),
            result: JitSlot::Empty,
        }),
        Op::Effect {
            pc: 2,
            inputs: [JitSlot::Empty; 3],
            output: JitSlot::Empty,
        },
    ] {
        let mut body = diamond();
        body.blocks[1].instructions.push(stop);
        check(body, false);
    }
}
