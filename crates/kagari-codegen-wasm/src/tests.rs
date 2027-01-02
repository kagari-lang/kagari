// Shared Wasmtime host with the isolated SDK oracle test target.
#[path = "../tests/support/engine.rs"]
mod engine;

use super::{Binding, Limits, MODULE, abi, compile};
use engine::Actor;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::ValueType as Ty},
    jit::{
        BlockParams, GroupResult, Home, JitBlock, JitBody, JitSlot, JitTrap, JumpKind, NativeSsa,
        ScalarCondition, ScalarOperand, ScalarTerminator as Term, Selection,
    },
    layout::transport::ScalarGroup,
    operations::LoopPredicate,
};
use std::process::Command;
use wasmparser::{Operator, Parser, Payload};

fn body(slots: &[Ty], params: usize, terms: Vec<Term>) -> JitBody {
    JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: slots.into(),
        param_count: params,
        refs: Box::new([]),
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: (0..slots.len()).map(|i| Home::Scalar(i as u16)).collect(),
            ..Default::default()
        },
        blocks: terms
            .into_iter()
            .map(|terminator| JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator,
            })
            .collect(),
    }
}

fn ret(id: u32, pc: usize) -> Term {
    Term::Return {
        pc,
        value: JitSlot::Scalar(id),
    }
}

fn pair(body: JitBody, tables: &[u32]) -> [Actor; 2] {
    [false, true].map(|dispatch| {
        let image = compile(
            &[Some(body.clone())],
            &CancellationToken::default(),
            dispatch,
            Binding::Current,
            MODULE,
        )
        .unwrap();
        assert!(image.entries[0].is_some());
        let mut sizes = Vec::new();
        for payload in Parser::new(0).parse_all(&image.bytes) {
            if let Payload::CodeSectionEntry(code) = payload.unwrap() {
                for op in code.get_operators_reader().unwrap() {
                    match op.unwrap() {
                        Operator::BrTable { targets } => sizes.push(targets.len()),
                        Operator::Unreachable => panic!("engine trap"),
                        _ => {}
                    }
                }
            }
        }
        if dispatch {
            assert_eq!(sizes[0] as usize, body.blocks.len());
        } else {
            assert_eq!(sizes, tables);
        }
        Actor::new(&image.bytes)
    })
}

fn run(actors: &mut [Actor; 2], args: &[u64], expected: u64, pc: u32) {
    let [a, b] = actors
        .each_mut()
        .map(|actor| actor.call("entry_0", args, 10, false));
    assert_eq!(a, b);
    assert_eq!((a.status, a.words[0], a.pc), (0, expected, pc));
}

#[test]
fn entry_swaps_and_three_cycles_only_commit_on_taken_for_edges() {
    for cycle in [2usize, 3] {
        let mut b = body(
            &[Ty::I32; 10],
            5,
            vec![
                Term::ForLoop {
                    predicate: LoopPredicate::Less,
                    pc: 0xabcdef,
                    index: 8,
                    next: 9,
                    limit: 4,
                    step: 1,
                    back: 0,
                    exit: 1,
                },
                Term::Return {
                    pc: 0xffffff,
                    value: JitSlot::Group(ScalarGroup::Three([5, 6, 9]), None),
                },
            ],
        );
        b.group_result = Some(GroupResult {
            words: ScalarGroup::Three([Ty::I32; 3]),
            root: false,
        });
        let mut joins = vec![];
        for i in 0..3 {
            let src = if i < cycle { (i + 1) % cycle } else { i };
            b.blocks[0].parameters.push(
                &mut joins,
                &[0, BlockParams::ENTRY],
                5 + i as u32,
                [5 + src as u32, i as u32],
            );
        }
        b.blocks[0]
            .parameters
            .push(&mut joins, &[0, BlockParams::ENTRY], 8, [9, 3]);
        b.ssa.joins = joins.into();
        let mut actors = pair(b, &[]);
        for n in 1..8 {
            let mut values = [11, 22, 33];
            values[..cycle].rotate_left((n - 1) % cycle);
            for actor in &mut actors {
                let reply = actor.call("entry_0", &[11, 22, 33, 0, n as u64], 10, false);
                assert_eq!(reply.status, 0);
                assert_eq!(reply.pc, 0xffffff);
                assert_eq!(reply.words, [values[0], values[1], n as u64, 3]);
                let poll = actor.call("entry_0", &[11, 22, 33, 0, n as u64], 10, true);
                if EXECUTION_CANCELLATION && n > 1 {
                    assert_eq!(
                        JitTrap::from_status(poll.status),
                        Some((JitTrap::CancelledBackEdge, 0xabcdef))
                    );
                } else {
                    assert_eq!(poll, reply);
                }
            }
        }
    }
}

#[test]
fn switch_critical_edges_share_only_their_predecessor_row() {
    for wide in [false, true] {
        let high = if wide { 1u64 << 48 } else { 2 };
        let ty = if wide { Ty::U64 } else { Ty::I32 };
        let mut b = body(
            &[ty, Ty::I32, Ty::I32, Ty::I32],
            3,
            vec![
                Term::Switch {
                    slot: 0,
                    cases: vec![(0, 2), (1, 1), (high, 1), (high + 1, 2)],
                    default: 1,
                },
                Term::Jump {
                    target: 2,
                    kind: JumpKind::Forward,
                },
                ret(3, 19),
            ],
        );
        let mut joins = vec![];
        b.blocks[2].parameters.push(&mut joins, &[0, 1], 3, [1, 2]);
        b.ssa.joins = joins.into();
        let mut actors = pair(b, if wide { &[] } else { &[4] });
        for (key, expected) in [(0, 11), (1, 22), (high, 22), (high + 1, 11), (99, 22)] {
            run(&mut actors, &[key, 11, 22], expected, 19);
        }
    }
}

#[test]
fn select_defines_only_the_hit() {
    let b = body(
        &[Ty::I32; 3],
        1,
        vec![
            Term::Select(Box::new(Selection {
                slot: 0,
                low: -1,
                dst: [1, 2],
                target: 1,
                default: 2,
                site: (0, 1),
                values: Box::new([7, -3, 13]),
            })),
            ret(2, 8),
            ret(0, 11),
        ],
    );
    let mut actors = pair(b, &[3]);
    for (key, value, pc) in [
        (-1i64, 7i64, 8),
        (0, -3, 8),
        (1, 13, 8),
        (2, 2, 11),
        (-2, -2, 11),
    ] {
        run(&mut actors, &[key as u64], value as u64, pc);
    }
}

#[test]
fn nested_two_entry_cycle_has_local_dispatch_and_two_parameterized_exits() {
    // The outer loop at 0 contains a multi-entry cycle 1 <-> 2.
    // Each arm steps the same counter, then exits to a distinct join.
    let step = |index, next, back, exit| Term::ForLoop {
        predicate: LoopPredicate::Less,
        pc: next,
        index,
        next,
        limit: 2,
        step: 1,
        back,
        exit,
    };
    let mut b = body(
        &[
            Ty::Bool,
            Ty::I32,
            Ty::I32,
            Ty::I32,
            Ty::I32,
            Ty::I32,
            Ty::I32,
            Ty::I32,
            Ty::I32,
            Ty::I32,
        ],
        3,
        vec![
            Term::Branch {
                condition: ScalarCondition::Truthy(0),
                yes: 1,
                no: 2,
            },
            step(4, 6, 2, 3),
            step(5, 7, 1, 4),
            Term::Branch {
                condition: ScalarCondition::LessI32 {
                    lhs: 8,
                    rhs: ScalarOperand::Immediate(4),
                },
                yes: 6,
                no: 5,
            },
            ret(9, 16),
            ret(8, 17),
            Term::Jump {
                target: 0,
                kind: JumpKind::BackEdge(19),
            },
        ],
    );
    let mut joins = vec![];
    b.blocks[0]
        .parameters
        .push(&mut joins, &[6, BlockParams::ENTRY], 3, [8, 1]);
    b.blocks[1].parameters.push(&mut joins, &[0, 2], 4, [3, 7]);
    b.blocks[2].parameters.push(&mut joins, &[0, 1], 5, [3, 6]);
    b.blocks[3].parameters.push(&mut joins, &[1], 8, [6]);
    b.blocks[4].parameters.push(&mut joins, &[2], 9, [7]);
    b.ssa.joins = joins.into();
    let mut actors = pair(b, &[2]);
    for (flag, limit, expected, pc) in [(1, 1, 4, 17), (0, 1, 1, 16), (1, 6, 6, 16), (0, 6, 6, 17)]
    {
        run(&mut actors, &[flag, 0, limit], expected, pc);
    }
}

#[test]
fn stripped_vm_differential() {
    // Keep the source compiler and VM outside this crate's dependency
    // graph, even for dev builds. Cargo shares the workspace lockfile.
    assert!(
        Command::new(env!("CARGO"))
            .args([
                "test",
                "--locked",
                "-p",
                "kagari-wasm-oracle",
                "--features",
                "cancellation",
                "--test",
                "differential",
                "--no-fail-fast"
            ])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn very_deep_dominator_tree_and_nesting_decline_are_body_local() {
    let mut terms: Vec<_> = (1..=4096)
        .map(|target| Term::Jump {
            target,
            kind: JumpKind::Forward,
        })
        .collect();
    terms.push(ret(0, 4096));
    let chain = body(&[Ty::I32], 1, terms);
    let oversized = body(
        &[Ty::I32; 3],
        1,
        vec![
            Term::Select(Box::new(Selection {
                slot: 0,
                low: 0,
                dst: [1, 2],
                target: 1,
                default: 2,
                site: (0, 1),
                values: vec![1; 2048].into(),
            })),
            ret(1, 2),
            ret(0, 3),
        ],
    );
    let cancel = CancellationToken::default();
    let input = [Some(oversized), Some(chain)];
    let image = compile(&input, &cancel, false, Binding::Current, MODULE).unwrap();
    assert!(image.entries[0].is_none());
    // A straight chain has no merges and needs only the error epilogue.
    let mut blocks = 0;
    for payload in Parser::new(0).parse_all(&image.bytes) {
        if let Payload::CodeSectionEntry(code) = payload.unwrap() {
            for op in code.get_operators_reader().unwrap() {
                if matches!(op.unwrap(), Operator::Block { .. }) {
                    blocks += 1;
                }
            }
        }
    }
    assert_eq!(blocks, 1);
    let mut actor = Actor::new(&image.bytes);
    let reply = actor.call(image.entries[1].as_ref().unwrap(), &[42], 10, false);
    assert_eq!((reply.status, reply.pc, reply.words[0]), (0, 4096, 42));
    cancel.cancel();
    assert!(
        compile(&input, &cancel, false, Binding::Current, MODULE)
            .is_err_and(|e| !e.is_unsupported())
    );
}

#[test]
fn raw_word_ingress_and_egress_preserve_distinct_carriers() {
    for (ty, bits) in [
        (Ty::Bool, 1),
        (Ty::Unit, 0),
        (Ty::Char, 0x10ffff),
        (Ty::I32, i32::MIN as u64),
        (Ty::F32, 0x7f81_2345),
        (Ty::F64, 0xfff0_1234_5678_9abc),
        (Ty::I64, u32::MAX as u64),
    ] {
        let mut actors = pair(body(&[ty], 1, vec![ret(0, 1)]), &[]);
        run(&mut actors, &[bits], bits, 1);
    }
}

#[test]
fn module_limits_preserve_complete_pairs_and_sparse_exports() {
    let cancel = CancellationToken::default();
    let scalar = body(&[Ty::I32], 1, vec![ret(0, 5)]);
    let input = [Some(scalar.clone()), None, Some(scalar)];
    for (limits, expected) in [
        (
            Limits {
                functions: abi::LEAVES + 3,
                ..MODULE
            },
            1,
        ),
        (
            Limits {
                bytes: 513,
                ..MODULE
            },
            0,
        ),
    ] {
        let image = compile(&input, &cancel, false, Binding::Current, limits).unwrap();
        assert!(image.entries[1].is_none());
        assert_eq!(image.entries.iter().flatten().count(), expected);
        let mut actor = Actor::new(&image.bytes);
        for entry in image.entries.iter().flatten() {
            let reply = actor.call(entry, &[42], 2, false);
            assert_eq!((reply.status, reply.pc, reply.words[0]), (0, 5, 42));
        }
    }
}

#[test]
fn field_offsets_follow_target_alignment_and_checked_ordinals() {
    use kagari_exec::{
        jit::{FieldLayout, FieldShape, Transfer},
        layout::TargetLayout,
    };

    for (target, expected, odd) in [
        (TargetLayout::WASM32, [8, 12, 16], 24),
        (TargetLayout::NATIVE64, [8, 16, 24], 32),
    ] {
        let offset = |refs, ordinal, op| {
            FieldLayout {
                refs,
                scalars: 1,
                ordinal,
                shape: FieldShape::Struct { mutable: true },
            }
            .offset(target, op)
        };
        let root = Transfer::ReadRoot(0);
        let scalar = Transfer::WriteScalar(0);
        assert_eq!(
            [offset(2, 0, root), offset(2, 1, root), offset(2, 0, scalar)],
            expected.map(Some)
        );
        assert_eq!(offset(3, 0, scalar), Some(odd));
        assert_eq!(offset(2, 2, root), None);
        assert_eq!(offset(2, 1, scalar), None);
        assert!(target.direct_heap());
    }
    assert!(!TargetLayout::WASM32.inline_enum());
    assert!(TargetLayout::NATIVE64.inline_enum());
}
