use super::*;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{BlockParams, Home, JitSlot, NativeSsa, ScalarCondition},
};

#[test]
fn checked_edits_rebuild_edges_and_keep_the_original_recoverable() {
    let cancel = CancellationToken::default();
    let mut join = BlockParams::default();
    let mut joins = Vec::new();
    join.push(&mut joins, &[1, 2], 3, [1, 2]);
    let arm = |dst| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![JitInstruction::Constant {
            dst,
            bits: dst.into(),
        }],
        terminator: ScalarTerminator::Jump {
            target: 3,
            kind: JumpKind::Forward,
        },
    };
    let source = [Some(JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![ValueType::Bool, ValueType::I32],
        param_count: 1,
        refs: Box::new([]),
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([
                Home::Scalar(0),
                Home::Scalar(1),
                Home::Scalar(1),
                Home::Scalar(1),
            ]),
            joins: joins.into(),
            ..Default::default()
        },
        blocks: vec![
            JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator: ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(0),
                    yes: 1,
                    no: 2,
                },
            },
            arm(1),
            arm(2),
            JitBlock {
                parameters: join,
                staged_entry: 0,
                instructions: vec![],
                terminator: ScalarTerminator::Return {
                    pc: 7,
                    value: JitSlot::Scalar(3),
                },
            },
        ],
    })];
    let mut graph = Graph::new(&source, OptConfig::default(), &cancel).unwrap();
    let cost = EditCost::default();
    assert!(
        !graph
            .edit(
                0,
                EditCost {
                    growth: 257,
                    ..cost
                },
                &cancel,
                |_, _| panic!("over budget")
            )
            .unwrap()
    );
    for (value, pc, reason) in [(1, 7, "dominate"), (3, 6, "origin"), (0, 7, "return type")] {
        let error = graph
            .edit(0, cost, &cancel, |body, _| {
                body.blocks[3].terminator = ScalarTerminator::Return {
                    pc,
                    value: JitSlot::Scalar(value),
                };
            })
            .unwrap_err();
        assert!(error.diagnostics[0].message.contains(reason));
        assert_eq!(graph.bodies(), source);
    }
    for (preds, inputs, reason) in [
        (&[1, 2][..], &[1, 0][..], "join type"),
        (&[1][..], &[1][..], "predecessor"),
    ] {
        let error = graph
            .edit(0, cost, &cancel, |body, _| {
                let mut joins = Vec::new();
                let join = &mut body.blocks[3].parameters;
                *join = BlockParams::default();
                join.push(&mut joins, preds, 3, inputs.iter().copied());
                body.ssa.joins = joins.into();
            })
            .unwrap_err();
        assert!(error.diagnostics[0].message.contains(reason));
        assert_eq!(graph.bodies(), source);
    }
    assert!(
        graph
            .edit(0, cost, &cancel, |body, _| {
                body.blocks[0].terminator = ScalarTerminator::Jump {
                    target: 1,
                    kind: JumpKind::Forward,
                };
                body.blocks[1].terminator = ScalarTerminator::Return {
                    pc: 7,
                    value: JitSlot::Scalar(1),
                };
                body.blocks.truncate(2);
                body.ssa.joins = Box::new([]);
                body.ssa.homes = Box::new([Home::Scalar(0), Home::Scalar(1)]);
            })
            .unwrap()
    );
    assert_eq!(graph.analysis(0).unwrap().dominance.order, [0, 1]);
    assert_eq!(source[0].as_ref().unwrap().blocks.len(), 4);
    // A small sibling still compiles in either projection order. A
    // mandatory offline consumer rejects the incomplete selection.
    let small = graph.bodies()[0].clone();
    let limits = OptConfig {
        analysis_steps: 10,
        ..OptConfig::default()
    };
    for (hot, cold) in [(0, 1), (1, 0)] {
        let mut pair = [None, None];
        pair[hot] = small.clone();
        pair[cold] = source[0].clone();
        let image = Graph::new(&pair, limits, &cancel).unwrap();
        assert_eq!(image.bodies()[hot], small);
        assert!(image.bodies()[cold].is_none());
        assert!(image.require_all().unwrap_err().is_unsupported());
    }
}
