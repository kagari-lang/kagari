use super::*;
use kagari_exec::{
    abi::representation::{SlotType, ValueType},
    heap::ArrayKind,
    jit::{
        BlockParams, CallArgs, Home, InstalledOp, Intrinsic, JitBlock, JitSlot, Join, JumpKind,
        NativeSsa, ScalarCondition, ScalarSnapshot, TagStorage, Transfer,
    },
    layout::storage::{ArrayStorage, PackedEnum},
    numeric_exec::payload::comparison::{Comparison, ComparisonDomain},
    operations::LoopPredicate,
};
use kagari_types::{
    arithmetic::{
        IntegerBinaryOp::{Add, Mul, Sub},
        OverflowPolicy,
    },
    scalar::{BuiltinType, IntegerType},
    ty::Ty,
};

fn block(instructions: Vec<JitInstruction>, terminator: ScalarTerminator) -> JitBlock {
    JitBlock {
        parameters: BlockParams::default(),
        staged_entry: 0,
        instructions,
        terminator,
    }
}

fn fragment(joins: Vec<Join>, blocks: Vec<JitBlock>) -> JitBody {
    JitBody {
        overflow: Default::default(),
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        slots: vec![],
        refs: Box::default(),
        param_count: 0,
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            joins: joins.into_boxed_slice(),
            ..Default::default()
        },
        blocks,
    }
}

#[test]
fn array_length_join_requires_the_same_evaluated_count_on_both_arms() {
    let mut joins = Vec::new();
    let mut exit = block(
        vec![],
        ScalarTerminator::Return {
            pc: 4,
            value: JitSlot::Root(6),
        },
    );
    exit.parameters.push(&mut joins, &[1, 2], 6, [3, 5]);
    let arm = |dst, count| {
        block(
            vec![JitInstruction::ArrayRepeat {
                pc: dst as usize,
                storage: ArrayStorage::plain(ArrayKind::I32),
                requires_host_check: false,
                dst,
                value: JitSlot::Scalar(2),
                count,
            }],
            ScalarTerminator::Jump {
                target: 3,
                kind: JumpKind::Fallthrough,
            },
        )
    };
    let mut body = fragment(
        joins,
        vec![
            block(
                vec![],
                ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(1),
                    yes: 1,
                    no: 2,
                },
            ),
            arm(3, 0),
            arm(5, 4),
            exit,
        ],
    );
    body.slots = vec![ValueType::U64, ValueType::Bool, ValueType::I32];
    body.param_count = 3;
    body.refs = Box::new([SlotType::Value(Ty::array(Box::new(Ty::builtin(
        BuiltinType::I32,
    ))))]);
    body.ssa.homes = Box::new([
        Home::Scalar(0),
        Home::Scalar(1),
        Home::Scalar(2),
        Home::Root(0),
        Home::Scalar(0),
        Home::Root(0),
        Home::Root(0),
    ]);
    let cancel = CancellationToken::default();
    body.blocks[2]
        .instructions
        .insert(0, JitInstruction::Copy { dst: 4, src: 0 });
    let proofs = Guards::derive(&body, &cancel).unwrap();
    assert_eq!(proofs.array_length(6), Some(ScalarOperand::Slot(0)));
    // Same physical count and root slots, different values. The right
    // arm's count does not dominate the join and must not be truncated.
    body.blocks[2].instructions[0] = JitInstruction::Constant {
        dst: 4,
        bits: (1u64 << 32) + 8,
    };
    let proofs = Guards::derive(&body, &cancel).unwrap();
    assert_eq!(proofs.array_length(5), Some(ScalarOperand::Slot(4)));
    assert_eq!(proofs.array_length(6), None);
}

fn guarded_loop() -> JitBody {
    // SSA fragment. On the first edge i0 < a.len(), on the back
    // edge i1 < b.len(). The header selects both array and index.
    let mut params = BlockParams::default();
    let mut joins = Vec::new();
    params.push(&mut joins, &[0, 2], 8, [0, 1]);
    params.push(&mut joins, &[0, 2], 9, [2, 3]);
    let check = |input, index, dst, yes| {
        let mut args = CallArgs {
            roots: 1,
            deferred: true,
            ..Default::default()
        };
        args.scalars.first = input;
        block(
            vec![
                JitInstruction::Primitive {
                    pc: dst as usize,
                    kind: InstalledOp::Intrinsic(Intrinsic::Length),
                    result: JitSlot::Scalar(dst),
                    args,
                },
                JitInstruction::Numeric {
                    pc: dst as usize + 1,
                    op: ScalarOperation::Compare {
                        domain: ComparisonDomain::U64,
                        condition: Comparison::Lt,
                    },
                    dst: dst + 1,
                    lhs: ScalarOperand::Slot(index),
                    rhs: Some(ScalarOperand::Slot(dst)),
                },
            ],
            ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(dst + 1),
                yes,
                no: 3,
            },
        )
    };
    let access = JitInstruction::Array {
        pc: 10,
        receiver: 8,
        index: 9,
        storage: ArrayStorage::plain(ArrayKind::I32),
        transfer: Transfer::ReadScalar(10),
    };
    let mut header = check(1, 3, 6, 2);
    header.parameters = params;
    header.instructions.insert(0, access);
    let mut body = fragment(
        joins,
        vec![
            check(0, 2, 4, 1),
            header,
            block(
                vec![],
                ScalarTerminator::Jump {
                    target: 1,
                    kind: JumpKind::BackEdge(11),
                },
            ),
            block(
                vec![],
                ScalarTerminator::Return {
                    pc: 12,
                    value: JitSlot::Empty,
                },
            ),
        ],
    );
    body.ssa.operands = Box::new([0, 1]);
    body
}

#[test]
fn a_selected_payload_must_follow_the_tested_value_on_every_edge() {
    let mut body = guarded_loop();
    let cancel = CancellationToken::default();
    let tag = |receiver, dst, storage, expected| JitInstruction::Enum {
        pc: dst as usize,
        dst,
        operation: EnumOp::Tag {
            receiver,
            storage,
            expected: Some(expected),
        },
    };
    let read = |operation| JitInstruction::Enum {
        pc: 10,
        dst: 10,
        operation,
    };
    body.blocks[0].instructions = vec![tag(0, 5, TagStorage::Immediate, 0)];
    body.blocks[1].instructions = vec![
        read(EnumOp::Scalar {
            receiver: 8,
            tag: 0,
        }),
        tag(1, 7, TagStorage::Immediate, 0),
    ];
    let effect = |body: &JitBody| {
        Guards::derive(body, &cancel)
            .unwrap()
            .effect(&body.blocks[1].instructions[0])
    };
    assert_eq!(effect(&body), NativeEffect::Local);
    body.blocks[1].instructions[1] = tag(8, 7, TagStorage::Immediate, 0);
    assert_eq!(effect(&body), NativeEffect::Runtime);
    body.blocks[1].instructions[1] = tag(1, 7, TagStorage::Immediate, 1);
    assert_eq!(effect(&body), NativeEffect::Runtime);

    // Even a singleton child (rank zero) requires its parent variant on
    // every edge. The reconstructed child has a separate SSA identity.
    body.blocks[1].instructions[0] = read(EnumOp::Nested {
        receiver: 8,
        tag: 0,
        child: PackedEnum::new(1, None).unwrap(),
    });
    assert_eq!(effect(&body), NativeEffect::Runtime);
    body.blocks[1].instructions[1] = tag(1, 7, TagStorage::Immediate, 0);
    assert_eq!(effect(&body), NativeEffect::Local);

    // Matching an empty variant cannot authorize a reference load.
    let storage = TagStorage::Direct(1);
    body.blocks[1].instructions = vec![read(EnumOp::Direct { receiver: 8 }), tag(1, 7, storage, 0)];
    body.blocks[0].instructions[0] = tag(0, 5, storage, 0);
    assert_eq!(effect(&body), NativeEffect::Runtime);
    body.blocks[0].instructions[0] = tag(0, 5, storage, 1);
    body.blocks[1].instructions[1] = tag(1, 7, storage, 1);
    assert_eq!(effect(&body), NativeEffect::Local);

    // A mixed group is guarded by its scalar tag, even though the
    // projected value occupies a separate root home.
    let group = |receiver, dst, tag| JitInstruction::Enum {
        pc: dst as usize,
        dst,
        operation: EnumOp::PairTag {
            binary: true,
            receiver,
            expected: Some(tag),
        },
    };
    body.blocks[0].instructions[0] = group(0, 5, 1);
    body.blocks[1].instructions = vec![
        read(EnumOp::GroupRoot {
            receiver: 8,
            payload: 9,
            tag: 1,
        }),
        group(1, 7, 1),
    ];
    assert_eq!(effect(&body), NativeEffect::Local);
    body.blocks[1].instructions[1] = group(3, 7, 1);
    assert_eq!(effect(&body), NativeEffect::Runtime);

    // Test the opposite tag on the backedge and take its false arm.
    // A third alternative removes the proof at the same join.
    body.blocks[1].instructions[1] = group(1, 7, 0);
    body.blocks[1].terminator = ScalarTerminator::Branch {
        condition: ScalarCondition::Truthy(7),
        yes: 3,
        no: 2,
    };
    assert_eq!(effect(&body), NativeEffect::Local);
    let JitInstruction::Enum {
        operation: EnumOp::PairTag { binary, .. },
        ..
    } = &mut body.blocks[1].instructions[1]
    else {
        unreachable!()
    };
    *binary = false;
    assert_eq!(effect(&body), NativeEffect::Runtime);

    // The first ordinal is constant. The latch can change it, so both
    // exits must reopen before publishing a decision for the header.
    body.blocks[0].instructions =
        vec![JitInstruction::Constant { dst: 0, bits: 1 }, group(0, 5, 1)];
    body.blocks[1].instructions = vec![group(8, 7, 0)];
    body.blocks[2].instructions = vec![JitInstruction::Constant { dst: 1, bits: 0 }];
    let facts = Guards::derive(&body, &cancel).unwrap();
    assert_eq!(facts.branches.get(&0), Some(&BranchChange::Constant(true)));
    assert!(!facts.branches.contains_key(&1));
    body.blocks[2].instructions = vec![JitInstruction::Constant { dst: 1, bits: 1 }];
    let facts = Guards::derive(&body, &cancel).unwrap();
    assert_eq!(facts.branches.get(&1), Some(&BranchChange::Constant(false)));
}

#[test]
fn every_input_must_check_the_selected_pair() {
    let mut body = guarded_loop();
    let cancel = CancellationToken::default();
    let proven = |body: &JitBody| Guards::derive(body, &cancel).unwrap().in_range(10);
    assert!(proven(&body));

    // Testing the old array on the last edge gives no bound on b.
    body.ssa.operands[1] = 8;
    assert!(!proven(&body));
    body.ssa.operands[1] = 1;
    // Both outcomes now reach the backedge, even when i1 == b.len().
    let ScalarTerminator::Branch { no, .. } = &mut body.blocks[1].terminator else {
        unreachable!()
    };
    *no = 2;
    assert!(!proven(&body));

    // Both paths to the latch now depend on the successful access at
    // PC 10. A store to the current pair can use that fact, a store
    // to either next input cannot, nor can the next loop iteration.
    let store = |pc, receiver, index| JitInstruction::Array {
        pc,
        receiver,
        index,
        storage: ArrayStorage::plain(ArrayKind::I32),
        transfer: Transfer::WriteScalar(10),
    };
    body.blocks[2].instructions.extend([
        JitInstruction::Copy { dst: 11, src: 9 },
        store(13, 8, 11),
        store(14, 1, 11),
        store(15, 8, 3),
    ]);
    let facts = Guards::derive(&body, &cancel).unwrap();
    assert!(facts.in_range(13));
    for pc in [10, 14, 15] {
        assert!(!facts.in_range(pc));
    }
}

#[test]
fn a_signed_loop_needs_nonnegative_indices_and_the_same_widened_extent() {
    // Allocate from n, start at zero via a copy, compare against n on
    // both edges and access through a separate conversion of the index.
    let mut header = BlockParams::default();
    let mut joins = Vec::new();
    header.push(&mut joins, &[1, 2], 6, [5, 9]);
    let widen = |dst, lhs| JitInstruction::Numeric {
        pc: dst as usize,
        op: ScalarOperation::IntegerConvert {
            source: IntegerType::I32,
            target: IntegerType::U64,
        },
        dst,
        lhs: ScalarOperand::Slot(lhs),
        rhs: None,
    };
    let entry = block(
        vec![
            JitInstruction::Constant { dst: 2, bits: 0 },
            widen(3, 0),
            JitInstruction::BindArrayLength {
                root: 4,
                length: ScalarOperand::Slot(3),
            },
        ],
        ScalarTerminator::Branch {
            condition: ScalarCondition::LessI32 {
                lhs: 2,
                rhs: ScalarOperand::Slot(0),
            },
            yes: 1,
            no: 3,
        },
    );
    let init = block(
        vec![JitInstruction::Copy { dst: 5, src: 2 }],
        ScalarTerminator::Jump {
            target: 2,
            kind: JumpKind::Fallthrough,
        },
    );
    let reads = vec![
        widen(7, 6),
        JitInstruction::Array {
            pc: 10,
            receiver: 4,
            index: 7,
            storage: ArrayStorage::plain(ArrayKind::I32),
            transfer: Transfer::ReadScalar(8),
        },
    ];
    let latch = |index, step| ScalarTerminator::ForLoop {
        predicate: LoopPredicate::Less,
        pc: 11,
        index,
        next: 9,
        limit: 0,
        step,
        back: 2,
        exit: 3,
    };
    let mut loop_body = block(reads, latch(6, 1));
    loop_body.parameters = header;
    let exit = block(
        vec![],
        ScalarTerminator::Return {
            pc: 12,
            value: JitSlot::Empty,
        },
    );
    let mut body = fragment(joins, vec![entry, init, loop_body, exit]);
    let proven = |body: &JitBody| {
        Guards::derive(body, &CancellationToken::default())
            .unwrap()
            .in_range(10)
    };
    body.overflow = OverflowPolicy::Wrapping;
    assert!(proven(&body));
    let set_index = |body: &mut JitBody, id| {
        let JitInstruction::Array { index, .. } = &mut body.blocks[2].instructions[1] else {
            unreachable!()
        };
        *index = id;
    };
    // Copying the seed before the comparison leaves the same proof
    // on the incoming column, even without an intervening move.
    let seed = body.blocks[1].instructions.pop().unwrap();
    body.blocks[0].instructions.push(seed);
    set_index(&mut body, 6);
    assert!(proven(&body));
    set_index(&mut body, 1);
    assert!(!proven(&body));
    set_index(&mut body, 7);
    body.blocks[2].terminator = latch(6, 2);
    assert!(!proven(&body));
    body.overflow = OverflowPolicy::Checked;
    assert!(proven(&body));
    body.blocks[2].terminator = latch(6, -1);
    assert!(!proven(&body));
    body.blocks[2].terminator = latch(1, 1);
    assert!(!proven(&body));
    body.blocks[2].terminator = latch(6, 1);
    // An explicit increment can use a separate latch. Its successful
    // comparison is conditional evidence until it feeds its own column.
    // The sealed read must use the same evaluated owner and index.
    body.ssa.operands = Box::new([7, 4]);
    let read = |deferred| JitInstruction::Primitive {
        pc: 10,
        kind: InstalledOp::Read(ArrayKind::I32),
        result: JitSlot::Scalar(8),
        args: CallArgs {
            deferred,
            roots: 1,
            scalars: ScalarSnapshot {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        },
    };
    let step = |index| JitInstruction::Numeric {
        pc: 11,
        op: ScalarOperation::Integer {
            domain: IntegerType::I32,
            op: IntegerBinaryOp::Add,
        },
        dst: 9,
        lhs: ScalarOperand::Slot(index),
        rhs: Some(ScalarOperand::Immediate(1)),
    };
    let mut joins = vec![];
    let mut header = BlockParams::default();
    header.push(&mut joins, &[1, 4], 6, [5, 9]);
    body.ssa.joins = joins.into_boxed_slice();
    body.blocks[2].parameters = header;
    body.blocks[2].instructions = vec![widen(7, 6), read(true), step(6)];
    body.blocks[2].terminator = ScalarTerminator::Branch {
        condition: ScalarCondition::LessI32 {
            lhs: 9,
            rhs: ScalarOperand::Slot(0),
        },
        yes: 4,
        no: 3,
    };
    body.blocks.push(block(
        vec![],
        ScalarTerminator::Jump {
            target: 2,
            kind: JumpKind::BackEdge(13),
        },
    ));
    assert!(proven(&body));
    body.blocks[2].instructions[1] = read(false);
    assert!(!proven(&body));
    body.blocks[2].instructions[1] = read(true);
    body.blocks[2].instructions[2] = step(1);
    assert!(!proven(&body));
    body.blocks[2].instructions[2] = step(6);
    body.blocks[0].instructions[1] = widen(3, 1);
    assert!(!proven(&body));
    body.blocks[0].instructions[1] = widen(3, 0);
    body.blocks[0].instructions[0] = JitInstruction::Constant {
        dst: 2,
        bits: u64::MAX,
    };
    assert!(!proven(&body));

    // Exit the first loop at either zero or its final unit increment.
    // The reverse loop tests the merged value and each new decrement.
    body.param_count = 2;
    body.blocks[0].instructions[0] = JitInstruction::Constant { dst: 2, bits: 0 };
    assert!(
        Guards::derive(&body, &CancellationToken::default())
            .unwrap()
            .fits(11)
    );
    let forward = body.ssa.joins.clone();
    let set_exit = |body: &mut JitBody, seed| {
        let mut joins = forward.to_vec();
        let mut exit = BlockParams::default();
        exit.push(&mut joins, &[0, 2], 10, [seed, 9]);
        let mut reverse = BlockParams::default();
        reverse.push(&mut joins, &[3, 5], 11, [10, 12]);
        body.ssa.joins = joins.into_boxed_slice();
        body.blocks[3].parameters = exit;
        body.blocks[5].parameters = reverse;
    };
    let positive = |rhs| ScalarTerminator::Branch {
        condition: ScalarCondition::LessI32 {
            lhs: 2,
            rhs: ScalarOperand::Slot(rhs),
        },
        yes: 5,
        no: 6,
    };
    let start = block(vec![], positive(10));
    let end = mem::replace(&mut body.blocks[3], start);
    let scan = block(
        vec![
            JitInstruction::Numeric {
                pc: 14,
                op: ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerBinaryOp::Sub,
                },
                dst: 12,
                lhs: ScalarOperand::Slot(11),
                rhs: Some(ScalarOperand::Immediate(1)),
            },
            widen(13, 12),
            JitInstruction::Array {
                pc: 15,
                receiver: 4,
                index: 13,
                storage: ArrayStorage::plain(ArrayKind::I32),
                transfer: Transfer::ReadScalar(14),
            },
        ],
        positive(12),
    );
    body.blocks.extend([scan, end]);
    set_exit(&mut body, 2);
    let reverse = |body: &JitBody| {
        let guards = Guards::derive(body, &CancellationToken::default()).unwrap();
        (guards.fits(14), guards.in_range(15))
    };
    assert_eq!(reverse(&body), (true, true));
    body.blocks[0].instructions[1] = widen(3, 1);
    // A short allocation faults on the forward read. Reaching the
    // reverse loop proves the entire range even when its extent was
    // independent of n. Reading a different owner loses that fact.
    assert!(!proven(&body));
    assert_eq!(reverse(&body), (true, true));
    body.ssa.operands[1] = 15;
    assert_eq!(reverse(&body), (true, false));
    body.ssa.operands[1] = 4;
    body.blocks[0].instructions[1] = widen(3, 0);
    // When n = 0 the other argument can still be positive. It
    // cannot share the last increment's upper bound at this join.
    set_exit(&mut body, 1);
    assert_eq!(reverse(&body), (true, false));
    set_exit(&mut body, 2);
    let JitInstruction::Numeric { rhs, .. } = &mut body.blocks[2].instructions[2] else {
        unreachable!()
    };
    *rhs = Some(ScalarOperand::Immediate(2));
    assert_eq!(reverse(&body), (true, false));
    body.blocks[2].instructions[2] = step(6);
    body.blocks[5].terminator = positive(11);
    // Testing the previous value admits one extra trip at zero.
    // Its subtraction produces -1 without overflow, but the read can trap.
    assert_eq!(reverse(&body), (true, false));
    body.blocks[5].terminator = positive(1);
    assert_eq!(reverse(&body), (false, false));
}

fn below_four(src: u32, dst: u32) -> JitInstruction {
    JitInstruction::Numeric {
        pc: dst as usize,
        op: ScalarOperation::Compare {
            domain: ComparisonDomain::U64,
            condition: Comparison::Lt,
        },
        dst,
        lhs: ScalarOperand::Slot(src),
        rhs: Some(ScalarOperand::Immediate(4)),
    }
}

fn increment(src: u32, dst: u32) -> JitInstruction {
    JitInstruction::Numeric {
        pc: dst as usize,
        op: ScalarOperation::Integer {
            domain: IntegerType::U64,
            op: IntegerBinaryOp::Add,
        },
        dst,
        lhs: ScalarOperand::Slot(src),
        rhs: Some(ScalarOperand::Immediate(1)),
    }
}

#[test]
fn excluding_equality_preserves_a_strict_bound_only_with_an_ordered_input() {
    let check = |ordered, reversed, step| {
        let mut params = BlockParams::default();
        let mut joins = Vec::new();
        params.push(&mut joins, &[0, 2], 3, [0, 5]);
        let branch = |dst, lhs, condition, rhs, yes, no| {
            block(
                vec![JitInstruction::Numeric {
                    pc: dst as usize,
                    op: ScalarOperation::Compare {
                        domain: ComparisonDomain::U64,
                        condition,
                    },
                    dst,
                    lhs: ScalarOperand::Slot(lhs),
                    rhs: Some(ScalarOperand::Slot(rhs)),
                }],
                ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(dst),
                    yes,
                    no,
                },
            )
        };
        let entry = branch(2, 0, Comparison::Le, if ordered { 1 } else { 7 }, 1, 3);
        let mut header = if reversed {
            branch(4, 1, Comparison::NotEq, 3, 2, 3)
        } else {
            branch(4, 3, Comparison::Eq, 1, 3, 2)
        };
        header.parameters = params;
        let mut add = increment(3, 5);
        let JitInstruction::Numeric { rhs, .. } = &mut add else {
            unreachable!()
        };
        *rhs = Some(ScalarOperand::Immediate(step));
        let latch = block(
            vec![add],
            ScalarTerminator::Jump {
                target: 1,
                kind: JumpKind::BackEdge(6),
            },
        );
        let exit = block(
            vec![increment(0, 8)],
            ScalarTerminator::Return {
                pc: 9,
                value: JitSlot::Empty,
            },
        );
        let mut body = fragment(joins, vec![entry, header, latch, exit]);
        body.overflow = OverflowPolicy::Checked;
        let guards = Guards::derive(&body, &CancellationToken::default()).unwrap();
        assert!(!guards.fits(8));
        guards.fits(5)
    };
    for reversed in [false, true] {
        assert!(check(true, reversed, 1));
        assert!(!check(false, reversed, 1));
        assert!(!check(true, reversed, 2));
    }
}

#[test]
fn an_unknown_unsigned_limit_excludes_max_only_on_the_strict_edge() {
    // A rotated loop copies the same seed into two columns. Only
    // the first column is checked again at the latch. A negative
    // i32 limit can widen to MAX, so a step of two can still fail.
    let mut params = BlockParams::default();
    let mut joins = Vec::new();
    params.push(&mut joins, &[1, 3], 7, [5, 9]);
    params.push(&mut joins, &[1, 3], 6, [4, 13]);
    let test = |dst, lhs, condition, rhs| JitInstruction::Numeric {
        pc: dst as usize,
        op: ScalarOperation::Compare {
            domain: ComparisonDomain::U64,
            condition,
        },
        dst,
        lhs: ScalarOperand::Slot(lhs),
        rhs: Some(ScalarOperand::Slot(rhs)),
    };
    let entry = block(
        vec![
            JitInstruction::Constant { dst: 1, bits: 0 },
            JitInstruction::Numeric {
                pc: 2,
                op: ScalarOperation::IntegerConvert {
                    source: IntegerType::I32,
                    target: IntegerType::U64,
                },
                dst: 2,
                lhs: ScalarOperand::Slot(0),
                rhs: None,
            },
            test(3, 1, Comparison::Lt, 2),
        ],
        ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(3),
            yes: 1,
            no: 4,
        },
    );
    // Unrelated copies must not compete for guard slots.
    let mut copies = vec![JitInstruction::Copy { dst: 4, src: 1 }];
    copies.extend(
        (0..OptConfig::default().edge_facts as u32).map(|i| JitInstruction::Copy {
            dst: 14 + i,
            src: 1,
        }),
    );
    copies.push(JitInstruction::Copy { dst: 5, src: 4 });
    let init = block(
        copies,
        ScalarTerminator::Jump {
            target: 2,
            kind: JumpKind::Fallthrough,
        },
    );
    let mut header = block(
        vec![
            increment(6, 8),
            increment(7, 9),
            test(10, 2, Comparison::Le, 9),
        ],
        ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(10),
            yes: 4,
            no: 3,
        },
    );
    header.parameters = params;
    let latch = block(
        vec![],
        ScalarTerminator::Jump {
            target: 2,
            kind: JumpKind::BackEdge(11),
        },
    );
    let exit = block(
        vec![],
        ScalarTerminator::Return {
            pc: 12,
            value: JitSlot::Empty,
        },
    );
    let mut body = fragment(joins, vec![entry, init, header, latch, exit]);
    body.overflow = OverflowPolicy::Checked;
    let fits = |body: &JitBody| {
        let guards = Guards::derive(body, &CancellationToken::default()).unwrap();
        [guards.fits(8), guards.fits(9)]
    };
    assert_eq!(fits(&body), [false, true]);
    *body.blocks[1].instructions.last_mut().unwrap() = JitInstruction::Copy { dst: 5, src: 13 };
    // Reaching the latch requires a successful checked increment of
    // input 13 on the first visit. Only the other column can reuse that.
    assert_eq!(fits(&body), [true, false]);
    *body.blocks[1].instructions.last_mut().unwrap() = JitInstruction::Copy {
        dst: 5,
        src: 14 + OptConfig::default().edge_facts as u32,
    };
    assert_eq!(fits(&body), [false, false]);
    *body.blocks[1].instructions.last_mut().unwrap() = JitInstruction::Copy { dst: 5, src: 4 };
    // The false edge of limit < next admits equality.
    body.blocks[2].instructions[2] = test(10, 2, Comparison::Lt, 9);
    assert_eq!(fits(&body), [false, false]);
    body.blocks[2].instructions[2] = test(10, 9, Comparison::Ge, 2);
    let replace_step = |body: &mut JitBody, step| {
        let JitInstruction::Numeric { lhs, rhs, .. } = &mut body.blocks[2].instructions[1] else {
            unreachable!()
        };
        *lhs = step;
        *rhs = Some(ScalarOperand::Slot(7));
    };
    replace_step(&mut body, ScalarOperand::Immediate(1));
    assert_eq!(fits(&body), [false, true]);
    replace_step(&mut body, ScalarOperand::Immediate(2));
    assert_eq!(fits(&body), [false, false]);
    // A variable step independent of the limit can fail on a later visit.
    replace_step(
        &mut body,
        ScalarOperand::Slot(14 + OptConfig::default().edge_facts as u32),
    );
    assert_eq!(fits(&body), [false, false]);
    // Starting at zero and adding the limit itself reaches the exit
    // on the first visit, even when that limit is u64::MAX.
    replace_step(&mut body, ScalarOperand::Slot(2));
    assert_eq!(fits(&body), [true, true]);
    assert_eq!(
        Guards::derive(&body, &CancellationToken::default())
            .unwrap()
            .branches
            .get(&2),
        Some(&BranchChange::Constant(true))
    );
}

#[test]
fn a_repeated_test_on_one_path_cannot_cover_another_predecessor() {
    // Both paths reach block 5. On 1 -> 3 -> 5 the same predicate
    // is tested twice. Only 2 -> 5 can prove the other incoming edge.
    let branch = |id, yes, no| ScalarTerminator::Branch {
        condition: ScalarCondition::Truthy(id),
        yes,
        no,
    };
    let exit = |pc| ScalarTerminator::Return {
        pc,
        value: JitSlot::Empty,
    };
    let mut body = fragment(
        vec![],
        vec![
            block(vec![below_four(0, 3)], branch(1, 1, 2)),
            block(vec![], branch(3, 3, 4)),
            block(vec![], branch(3, 5, 4)),
            block(vec![], branch(3, 5, 4)),
            block(vec![], exit(5)),
            block(vec![increment(0, 6)], branch(3, 6, 4)),
            block(vec![], exit(7)),
        ],
    );
    let guards = |body: &JitBody| Guards::derive(body, &CancellationToken::default()).unwrap();
    let facts = guards(&body);
    assert!(facts.fits(6));
    assert_eq!(facts.branches.get(&5), Some(&BranchChange::Constant(true)));
    body.blocks[2].terminator = branch(2, 5, 4);
    let facts = guards(&body);
    assert!(!facts.fits(6));
    assert!(!facts.branches.contains_key(&5));

    // Integer equality with itself is reflexive. A floating operand
    // can be NaN, even when both uses have the same reaching definition.
    let compare = |domain| JitInstruction::Numeric {
        pc: 3,
        dst: 3,
        op: ScalarOperation::Compare {
            domain,
            condition: Comparison::Eq,
        },
        lhs: ScalarOperand::Slot(0),
        rhs: Some(ScalarOperand::Slot(0)),
    };
    let mut same = fragment(
        vec![],
        vec![
            block(vec![compare(ComparisonDomain::I64)], branch(3, 1, 2)),
            block(vec![], exit(4)),
            block(vec![], exit(5)),
        ],
    );
    assert_eq!(
        guards(&same).branches.get(&0),
        Some(&BranchChange::Constant(true))
    );
    same.blocks[0].instructions[0] = compare(ComparisonDomain::F64);
    assert!(guards(&same).branches.is_empty());
}

#[test]
fn a_deep_guard_chain_retains_the_nearest_proof_and_checks_the_rest() {
    let count = OptConfig::default().edge_facts as u32 + 1;
    let mut blocks: Vec<_> = (0..count)
        .map(|i| {
            block(
                vec![below_four(i, count + i)],
                ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(count + i),
                    yes: i as usize + 1,
                    no: count as usize + 1,
                },
            )
        })
        .collect();
    let pc = 2 * count;
    blocks.push(block(
        vec![
            increment(0, pc),
            increment(count - 1, pc + 1),
            increment(pc + 5, pc + 6),
        ],
        ScalarTerminator::Return {
            pc: pc as usize + 2,
            value: JitSlot::Empty,
        },
    ));
    blocks.push(block(
        vec![],
        ScalarTerminator::Return {
            pc: pc as usize + 3,
            value: JitSlot::Empty,
        },
    ));
    // Both the oldest comparison and the literal leave the bounded
    // edge state. Only the literal can be recovered from its definition.
    blocks[0].instructions.extend([
        JitInstruction::Constant {
            dst: pc + 4,
            bits: u64::MAX - 1,
        },
        JitInstruction::Copy {
            dst: pc + 5,
            src: pc + 4,
        },
    ]);
    let body = fragment(vec![], blocks);
    let guards = Guards::derive(&body, &CancellationToken::default()).unwrap();
    assert!(!guards.fits(pc as usize));
    assert!(guards.fits(pc as usize + 1));
    assert!(guards.fits(pc as usize + 6));
}

#[test]
fn a_literal_limit_bounds_the_access_and_the_step_independently() {
    let mut body = guarded_loop();
    let cancel = CancellationToken::default();
    // Both incoming comparisons use four. Even a very large step
    // can fit, but the array must still contain index three.
    body.blocks[0].instructions[0] = JitInstruction::Constant { dst: 4, bits: 4 };
    let header = &mut body.blocks[1].instructions;
    header[1] = JitInstruction::Constant { dst: 6, bits: 4 };
    let set_extent = |body: &mut JitBody, count| {
        for (i, block) in body.blocks.iter_mut().take(2).enumerate() {
            let code = &mut block.instructions;
            code.retain(|op| !matches!(op, JitInstruction::BindArrayLength { .. }));
            code.push(JitInstruction::BindArrayLength {
                root: i as u32,
                length: ScalarOperand::Immediate(count),
            });
        }
    };
    header.extend([
        JitInstruction::Constant {
            dst: 11,
            bits: u64::MAX - 3,
        },
        JitInstruction::Numeric {
            pc: 13,
            op: ScalarOperation::Integer {
                domain: IntegerType::U64,
                op: IntegerBinaryOp::Add,
            },
            dst: 12,
            lhs: ScalarOperand::Slot(9),
            rhs: Some(ScalarOperand::Slot(11)),
        },
    ]);
    set_extent(&mut body, 3);
    let narrow = Guards::derive(&body, &cancel).unwrap();
    assert!(!narrow.in_range(10));
    assert!(narrow.fits(13));

    set_extent(&mut body, 4);
    body.blocks[1].instructions[3] = JitInstruction::Constant {
        dst: 11,
        bits: u64::MAX - 2,
    };
    let wide = Guards::derive(&body, &cancel).unwrap();
    assert!(wide.in_range(10));
    assert!(!wide.fits(13));
}

#[test]
fn a_nested_loop_keeps_the_outer_guard_on_later_entries() {
    // The inner counter reaches widening before the outer increment
    // runs. A larger outer input can still only come from the guard.
    let mut joins = Vec::new();
    let mut outer = block(
        vec![below_four(1, 2)],
        ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(2),
            yes: 2,
            no: 4,
        },
    );
    outer.parameters.push(&mut joins, &[0, 3], 1, [0, 6]);
    let mut inner = block(
        vec![increment(3, 4), below_four(4, 5)],
        ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(5),
            yes: 2,
            no: 3,
        },
    );
    inner.parameters.push(&mut joins, &[1, 2], 3, [0, 4]);
    let mut body = fragment(
        joins,
        vec![
            block(
                vec![JitInstruction::Constant { dst: 0, bits: 0 }],
                ScalarTerminator::Jump {
                    target: 1,
                    kind: JumpKind::Fallthrough,
                },
            ),
            outer,
            inner,
            block(
                vec![increment(1, 6)],
                ScalarTerminator::Jump {
                    target: 1,
                    kind: JumpKind::BackEdge(7),
                },
            ),
            block(
                vec![],
                ScalarTerminator::Return {
                    pc: 8,
                    value: JitSlot::Scalar(1),
                },
            ),
        ],
    );
    let cancel = CancellationToken::default();
    let bounded = Guards::derive(&body, &cancel).unwrap();
    assert!(bounded.fits(4));
    assert!(bounded.fits(6));

    // A guard on another input does not constrain the outer counter.
    body.blocks[1].instructions[0] = below_four(7, 2);
    let unrelated = Guards::derive(&body, &cancel).unwrap();
    assert!(unrelated.fits(4));
    assert!(!unrelated.fits(6));
}

#[test]
fn widening_cannot_rebuild_a_growing_bound_through_another_name() {
    // Two independent zeroes both bound x. If each iteration drops
    // one link but reconstructs its equivalent, analysis can advance
    // one integer at a time until the work limit discards all facts.
    let state = |upper, anchors: &[u32]| {
        let mut s = State::new(OptConfig::default().edge_facts);
        s.restrict(0, Interval { lo: 0, hi: upper });
        s.restrict(1, Interval::exact(0));
        s.restrict(2, Interval::exact(0));
        for &anchor in anchors {
            s.assume(0, anchor, upper);
        }
        s
    };
    let mut header = state(5, &[1]);
    assert!(header.join(&state(6, &[1, 2]), Merge::Widen));
    assert!(!header.join(&state(7, &[1, 2]), Merge::Widen));
    assert_eq!(header.span(0).lo, 0);
    assert_eq!(header.span(0).hi, Interval::UNKNOWN.hi);
}

#[test]
fn division_guards_survive_only_on_the_proven_paths() {
    let divide = |pc, dst, lhs, op| JitInstruction::Numeric {
        pc,
        op: ScalarOperation::Integer {
            domain: IntegerType::I32,
            op,
        },
        dst,
        lhs,
        rhs: Some(ScalarOperand::Slot(0)),
    };
    let exit = |pc| ScalarTerminator::Return {
        pc,
        value: JitSlot::Empty,
    };
    let positive = ScalarOperand::Immediate(17);
    let any = ScalarOperand::Slot(1);
    let mut body = fragment(
        vec![],
        vec![
            block(
                vec![],
                ScalarTerminator::Branch {
                    condition: ScalarCondition::LessI32 {
                        lhs: 0,
                        rhs: ScalarOperand::Immediate(1),
                    },
                    yes: 1,
                    no: 2,
                },
            ),
            block(vec![divide(2, 2, positive, IntegerBinaryOp::Rem)], exit(3)),
            block(
                vec![
                    divide(4, 3, positive, IntegerBinaryOp::Div),
                    divide(5, 4, any, IntegerBinaryOp::Rem),
                ],
                exit(6),
            ),
        ],
    );
    let cancel = CancellationToken::default();
    let facts = Guards::derive(&body, &cancel).unwrap();
    let proven = Division {
        nonzero: true,
        no_overflow: true,
        unsigned: true,
    };
    assert_eq!(facts.division(4), proven);
    assert_eq!(
        facts.division(5),
        Division {
            unsigned: false,
            ..proven
        }
    );
    assert_eq!(
        facts.division(2),
        Division {
            no_overflow: true,
            ..Default::default()
        }
    );

    // The same source site can also be reached with zero or MIN / -1.
    // Do not retain a proof from whichever block was visited first.
    body.blocks[1]
        .instructions
        .push(divide(4, 5, any, IntegerBinaryOp::Div));
    assert_eq!(
        Guards::derive(&body, &cancel).unwrap().division(4),
        Division::default()
    );
}

#[test]
fn mathematical_bounds_cover_negative_products_remainders_and_both_machine_limits() {
    let full = Interval::domain(IntegerType::I64);
    let unsigned = Interval::domain(IntegerType::U64);
    assert_eq!(
        full.arithmetic(Mul, Interval::exact(-3)).unwrap(),
        Interval {
            lo: -3 * i128::from(i64::MAX),
            hi: -3 * i128::from(i64::MIN)
        }
    );
    assert!(unsigned.arithmetic(Mul, unsigned).is_none());
    // The result sign cannot detect a second wrap or distinguish
    // legitimate zero from a negative product of exactly -2^width.
    for ty in [IntegerType::I8, IntegerType::I32, IntegerType::I64] {
        let domain = Interval::domain(ty);
        let word = 1i128 << ty.layout().0;
        for (lo, hi, expected) in [
            (0, word - 1, OverflowCheck::RejectNegative),
            (0, word, OverflowCheck::Full),
            (-word, -1, OverflowCheck::RejectNonnegative),
            (-word, 0, OverflowCheck::Full),
            (-word - 1, -1, OverflowCheck::Full),
        ] {
            assert_eq!(Interval { lo, hi }.overflow(domain), expected);
        }
    }
    assert_eq!(
        Interval { lo: 0, hi: 256 }.overflow(Interval::domain(IntegerType::U8)),
        OverflowCheck::Full
    );
    assert_eq!(
        full.remainder(Interval::exact(-127)),
        Interval { lo: -126, hi: 126 }
    );
    assert_eq!(
        unsigned.remainder(Interval::exact(127)),
        Interval { lo: 0, hi: 126 }
    );
    for (ty, op, unit) in [
        (IntegerType::I8, Sub, 1),
        (IntegerType::U8, Add, 1),
        (IntegerType::I64, Add, -1),
        (IntegerType::U64, Sub, 1),
    ] {
        let domain = Interval::domain(ty);
        let math = domain.arithmetic(op, Interval::exact(unit)).unwrap();
        let success = math.result(domain, OverflowPolicy::Checked);
        assert!(success.inside(domain));
        assert_ne!(success, domain);
        assert_eq!(math.result(domain, OverflowPolicy::Wrapping), domain);
    }
}
