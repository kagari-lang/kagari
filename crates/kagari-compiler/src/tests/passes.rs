use crate::tests::common::lower_root;
use crate::{bytecode::compact_emit, source::lower::instances::MirLoweringOptions, tests::common};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::Origin, verify::VerifiedCompactProgram};
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    instruction::{CallTarget, Constant, Instruction, Terminator},
    passes::{OptLevel, PassOptions, PassResult, optimize},
    verify::{MirVerificationErrorKind, VerifiedMirModule, verify_mir},
};

fn checked(source: &str) -> VerifiedMirModule {
    lower_root(&common::program_ok(source), &Default::default()).unwrap()
}

fn optimized(module: VerifiedMirModule) -> PassResult {
    optimize(module, &Default::default(), &Default::default()).unwrap()
}

#[test]
fn scalar_folding_removes_dead_paths_and_rebuilds_verified_metadata() {
    let input = common::program_ok("fn main() -> i32 { if 1 + 2 == 3 { 42 } else { 0 } }");
    let original = lower_root(&input, &Default::default()).unwrap();
    let before = common::compact_with_edited_root(&input, &original);
    let result = optimized(original.clone());
    assert!(result.statistics.constants_folded >= 2);
    assert_eq!(result.statistics.branches_simplified, 1);

    let function = &result.module.functions[0];
    assert!(matches!(
        function.blocks[0].terminator,
        Some(Terminator::Jump(_))
    ));
    assert!(
        function.blocks[0]
            .instructions
            .iter()
            .all(|instruction| !matches!(
                instruction,
                Instruction::Binary { .. } | Instruction::Numeric { .. }
            ))
    );
    assert_eq!(
        function.blocks.len() + 1,
        original.functions[0].blocks.len()
    );
    let after = common::compact_with_edited_root(&input, &result.module);
    assert!(after.functions[0].words.len() < before.functions[0].words.len());
    for block in &function.blocks {
        assert_eq!(block.instructions.len(), block.instruction_spans.len());
        assert_eq!(block.instructions.len(), block.instruction_scopes.len());
    }
    assert_eq!(function.debug.source, original.functions[0].debug.source);
}

#[test]
fn optimized_statement_breakpoints_survive_without_redundant_field_loads() {
    let source = include_str!("../../tests/fixtures/debug-optimized-observations.kgr");
    let input = common::program_ok(source);
    let original = lower_root(&input, &Default::default()).unwrap();
    let offsets = [
        source.find("    record.value;").unwrap() + "    record.".len(),
        source.find("    record;").unwrap() + "    ".len(),
        source.find("    first;").unwrap() + "    ".len(),
        source.find('+').unwrap(),
    ];
    for level in [OptLevel::Debug, OptLevel::Release] {
        let result = optimize(
            original.clone(),
            &PassOptions {
                level,
                ..Default::default()
            },
            &Default::default(),
        )
        .unwrap();
        let mir = common::mir_with_edited_root(&input, &result.module);
        let cancel = CancellationToken::default();
        let bytecode = compact_emit::emit_with_level(&mir, level, &cancel).unwrap();
        let verified = VerifiedCompactProgram::new(bytecode, &cancel).unwrap();
        let entry = &verified.program().functions[0];
        for offset in offsets {
            assert!(
                entry
                    .debug
                    .origins
                    .iter()
                    .any(|point| matches!(&point.origin, Origin::Source { span, .. } if span.contains(&(offset as u32)))),
                "{level:?} lost breakpoint at {offset}"
            );
        }
        if level == OptLevel::Release {
            let field_loads = result.module.functions[0]
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter(|instruction| matches!(instruction, Instruction::ReadAggregateField { .. }))
                .count();
            assert_eq!(field_loads, 1);
        }
    }
}

#[test]
fn checked_traps_calls_and_allocations_are_not_discarded() {
    for source in [
        "fn main() { 2147483647 + 1; }",
        "fn main() { 1 / 0; }",
        "fn main() { 1i8 << 8; }",
        "fn main() { 127i8 + 1i8; }",
        "fn main() { 18446744073709551615u64 + 1u64; }",
    ] {
        let input = common::program_ok(source);
        let original = lower_root(&input, &Default::default()).unwrap();
        let result = optimized(original.clone());
        let before = common::compact_with_edited_root(&input, &original);
        let after = common::compact_with_edited_root(&input, &result.module);
        assert_eq!(
            before.functions[0].words, after.functions[0].words,
            "{source}"
        );
    }
    let input = common::program_ok("fn touch() {} fn main() { touch(); [1, 2]; }");
    let original = lower_root(&input, &Default::default()).unwrap();
    let result = optimized(original.clone());
    for (before, after) in original.functions.iter().zip(&result.module.functions) {
        for (before, after) in before.blocks.iter().zip(&after.blocks) {
            for (before, after) in before.instructions.iter().zip(&after.instructions) {
                if before.effects().calls || before.effects().allocates {
                    assert_eq!(format!("{before:?}"), format!("{after:?}"));
                }
            }
        }
    }
}

#[test]
fn compaction_reseals_multiple_blocks_with_exact_call_provenance() {
    let mut raw = checked(
        "fn touch(value: i32) {} fn main(flag: bool) { 101; 102; touch(1); if flag { 201; touch(2); 202; touch(3); } else { 301; 302; touch(4); } }",
    ).into_unverified();
    for block in raw.functions.iter_mut().flat_map(|body| &mut body.blocks) {
        for (instruction, span) in block.instructions.iter().zip(&mut block.instruction_spans) {
            if matches!(
                instruction,
                Instruction::LoadConst {
                    constant: Constant::I32(101..),
                    ..
                }
            ) {
                *span = Default::default();
            }
        }
    }
    let original = verify_mir(raw, &Default::default()).unwrap();
    let calls = |module: &VerifiedMirModule| {
        module
            .functions
            .iter()
            .enumerate()
            .flat_map(|(function, body)| {
                body.blocks
                    .iter()
                    .enumerate()
                    .flat_map(move |(block, body)| {
                        body.instructions
                            .iter()
                            .enumerate()
                            .filter(|(_, instruction)| {
                                matches!(instruction, Instruction::Call { .. })
                            })
                            .map(move |(index, instruction)| {
                                (
                                    function,
                                    block,
                                    format!("{instruction:?}"),
                                    body.instruction_spans[index],
                                    body.instruction_scopes[index],
                                )
                            })
                    })
            })
            .collect::<Vec<_>>()
    };
    let result = optimized(original.clone());
    assert_eq!(calls(&result.module), calls(&original));
    assert_eq!(calls(&result.module).len(), 4);
    assert!(result.statistics.dead_operations_removed >= 6);
    let changed_blocks = original
        .functions
        .iter()
        .zip(&result.module.functions)
        .flat_map(|(before, after)| before.blocks.iter().zip(&after.blocks))
        .filter(|(before, after)| before.instructions.len() > after.instructions.len())
        .count();
    assert!(changed_blocks >= 3);

    // Find the exact work boundary rather than freezing unrelated passes' costs.
    // Compaction is the last optimization work consumer, so the final failing
    // budget reaches its cleanup rather than stopping at optimize's entry.
    let mut insufficient = 0;
    let mut sufficient = PassOptions::default().max_work;
    while insufficient + 1 < sufficient {
        let limit = insufficient + (sufficient - insufficient) / 2;
        match optimize(
            original.clone(),
            &PassOptions {
                max_work: limit,
                ..Default::default()
            },
            &Default::default(),
        ) {
            Ok(_) => sufficient = limit,
            Err(error) => {
                assert_eq!(
                    error.kind,
                    MirVerificationErrorKind::Limit {
                        resource: "MIR optimization work",
                        limit,
                    }
                );
                insufficient = limit;
            }
        }
    }
    assert_eq!(
        optimize(
            original.clone(),
            &PassOptions {
                max_work: sufficient,
                ..Default::default()
            },
            &Default::default()
        )
        .unwrap()
        .statistics,
        result.statistics,
    );
    assert!(matches!(
        optimize(
            original,
            &PassOptions {
                max_work: insufficient,
                ..Default::default()
            },
            &Default::default()
        )
        .unwrap_err()
        .kind,
        MirVerificationErrorKind::Limit { .. }
    ));
}

#[test]
fn scalar_facts_do_not_flow_through_heap_reads_or_calls() {
    let result = optimized(checked(
        "fn touch() {} fn main() -> i32 { val x = [1]; touch(); if x[0] == 1 { 2 } else { 3 } }",
    ));
    assert_eq!(result.statistics.branches_simplified, 0);
    let main = result
        .module
        .functions
        .iter()
        .find(|f| f.name == "main")
        .unwrap();
    assert!(
        main.blocks
            .iter()
            .any(|block| { matches!(block.terminator, Some(Terminator::Branch { .. })) })
    );
    let mut instructions = main.blocks.iter().flat_map(|block| &block.instructions);
    assert!(
        instructions.any(|instruction| matches!(instruction, Instruction::Call {
        callee: CallTarget::Function(id), ..
    } if result.module.functions[id.index()].name == "touch"))
    );
    assert!(
        instructions
            .any(|instruction| matches!(instruction, Instruction::ReadAggregateIndex { .. }))
    );
}

#[test]
fn raw_unsigned_arithmetic_is_trapping_even_without_a_result_use() {
    let mut raw = checked("fn main(value: u64) { value + 1u64; }").into_unverified();
    let mut replaced = false;
    for instruction in &mut raw.functions[0].blocks[0].instructions {
        if let Instruction::Binary { op, .. } = instruction {
            *op = BinaryOp::Add;
            replaced = true;
        }
        if let Instruction::Numeric {
            dst,
            lhs,
            rhs: Some(rhs),
            ..
        } = instruction
        {
            *instruction = Instruction::Binary {
                dst: *dst,
                op: BinaryOp::Add,
                lhs: *lhs,
                rhs: *rhs,
            };
            replaced = true;
        }
    }
    assert!(replaced);
    let result = optimized(common::verify_edited(raw).unwrap());
    assert!(
        result.module.functions[0].blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction,
                Instruction::Binary {
                    op: BinaryOp::Add,
                    ..
                }
            ) && instruction.effects().may_trap)
    );
}

#[test]
fn pass_limits_and_cancellation_do_not_publish_partial_modules() {
    let original = checked("fn main() -> i32 { 1 + 2 }");
    let error = optimize(
        original.clone(),
        &PassOptions {
            max_work: 0,
            ..Default::default()
        },
        &Default::default(),
    )
    .unwrap_err();
    assert_eq!(
        error.kind,
        MirVerificationErrorKind::Limit {
            resource: "MIR optimization work",
            limit: 0
        }
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        optimize(original, &Default::default(), &cancel)
            .unwrap_err()
            .kind,
        MirVerificationErrorKind::Cancelled
    );
}

#[test]
fn compiler_options_apply_the_public_frontend_free_pass_pipeline() {
    let source = common::program_ok("fn main() -> i32 { 6 * 7 }");
    let module = lower_root(
        &source,
        &MirLoweringOptions {
            optimization: PassOptions::default(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        module.functions[0].blocks[0]
            .instructions
            .iter()
            .any(|instruction| matches!(
                instruction,
                Instruction::LoadConst {
                    constant: Constant::I32(42),
                    ..
                }
            ))
    );
    assert_eq!(module.functions[0].blocks[0].instructions.len(), 1);
    common::compact_with_edited_root(&source, &module);
}

#[test]
fn folded_integers_respect_width_signedness_and_shift_rules() {
    for (source, expected) in [
        ("fn main() -> i8 { 126i8 + 1i8 }", Constant::I32(127)),
        ("fn main() -> u8 { 255u8 << 1 }", Constant::I64(254)),
        ("fn main() -> i8 { -128i8 >> 7 }", Constant::I32(-1)),
        (
            "fn main() -> u64 { 18446744073709551614u64 + 1u64 }",
            Constant::U64(u64::MAX),
        ),
    ] {
        let input = common::program_ok(source);
        let result = optimized(lower_root(&input, &Default::default()).unwrap());
        let block = &result.module.functions[0].blocks[0];
        let Some(Terminator::Return(Some(value))) = block.terminator else {
            panic!("return: {source}")
        };
        assert!(
            block.instructions.iter().any(|instruction| matches!(
                instruction, Instruction::LoadConst { dst, constant }
                    if *dst == value && *constant == expected
            )),
            "{source}"
        );
        common::compact_with_edited_root(&input, &result.module);
    }
}

#[test]
fn constant_branch_can_be_simplified_without_removing_a_call() {
    let mut raw = checked("fn touch() {} fn main() -> i32 { touch(); if true { 1 } else { 2 } }")
        .into_unverified();
    let function = raw.functions.iter_mut().find(|f| f.name == "main").unwrap();
    let block = &mut function.blocks[0];
    let call = block
        .instructions
        .iter()
        .position(|i| matches!(i, Instruction::Call { .. }))
        .unwrap();
    // Move the call after the condition's definition, keeping all origin vectors aligned.
    let instruction = block.instructions.remove(call);
    let span = block.instruction_spans.remove(call);
    let scope = block.instruction_scopes.remove(call);
    block.instructions.push(instruction);
    block.instruction_spans.push(span);
    block.instruction_scopes.push(scope);
    let result = optimized(common::verify_edited(raw).unwrap());
    assert_eq!(result.statistics.branches_simplified, 1);
    let main = result
        .module
        .functions
        .iter()
        .find(|f| f.name == "main")
        .unwrap();
    assert!(
        main.blocks[0]
            .instructions
            .iter()
            .enumerate()
            .any(|(index, instruction)| {
                matches!(instruction, Instruction::Call { .. })
                    && main.blocks[0].instruction_spans[index] == span
            })
    );
}

#[test]
fn live_float_arithmetic_and_potentially_trapping_casts_are_preserved() {
    for source in [
        "fn main() -> f64 { 1.25 + 2.5 }",
        "fn main(value: i8) { value as i32; }",
    ] {
        let input = common::program_ok(source);
        let original = lower_root(&input, &Default::default()).unwrap();
        let result = optimized(original.clone());
        let before = common::compact_with_edited_root(&input, &original);
        let after = common::compact_with_edited_root(&input, &result.module);
        assert_eq!(
            before.functions[0].words, after.functions[0].words,
            "{source}"
        );
    }
}

#[test]
fn local_forwarding_keeps_stores_and_constant_control_flow_origins() {
    let original = checked(
        "fn main(n: i32) -> i32 { var i = 0; var sum = 0; while i < n { val old = i; sum += old % 7; i = old + 1; } sum }",
    );
    let result = optimized(original.clone());
    assert!(result.statistics.copies_removed > 0);
    assert!(result.statistics.constants_reused > 0);
    let function = &result.module.functions[0];
    assert!(
        function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|instruction| matches!(instruction, Instruction::StoreLocal { .. }))
    );
    let origins = |module: &VerifiedMirModule| {
        module.functions[0]
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(block_index, block)| {
                block
                    .instructions
                    .iter()
                    .enumerate()
                    .filter_map(move |(index, instruction)| {
                        if let Instruction::LoadConst {
                            constant: Constant::I32(value @ (7 | 1)),
                            ..
                        } = instruction
                        {
                            Some((
                                block_index,
                                *value,
                                block.instruction_spans[index],
                                block.instruction_scopes[index],
                            ))
                        } else {
                            None
                        }
                    })
            })
            .collect::<Vec<_>>()
    };
    let expected = origins(&original);
    assert_eq!(expected.len(), 2);
    assert!(
        expected
            .iter()
            .all(|(block, ..)| *block != function.entry.index())
    );
    assert_eq!(origins(&result.module), expected);
}

#[test]
fn cfg_local_snapshots_merge_only_when_every_predecessor_agrees() {
    for source in [
        "fn main(flag: bool, value: i32) -> i32 { var copy = value; if flag { copy + 1; } else { copy + 2; } copy + 3 }",
        "fn main(flag: bool, value: i32) -> i32 { var copy = value; if flag { copy = value + 1; } else { copy = value + 2; } copy + 3 }",
        "fn main(n: i32) -> i32 { var copy = 0; while copy < n { copy += 1; } copy }",
        "fn touch() {} fn main(flag: bool, value: i32) -> i32 { var copy = value; if flag { touch(); } copy + 3 }",
    ] {
        let original = checked(source);
        let result = optimized(original.clone());
        let stores = |module: &VerifiedMirModule| {
            module
                .functions
                .iter()
                .flat_map(|function| &function.blocks)
                .flat_map(|block| &block.instructions)
                .filter(|instruction| matches!(instruction, Instruction::StoreLocal { .. }))
                .count()
        };
        assert_eq!(
            stores(&result.module),
            stores(&original),
            "named debug stores remain: {source}"
        );
    }
    let result = optimized(checked(
        "fn main(flag: bool, value: i32) -> i32 { var copy = value; if flag { copy + 1; } else { copy + 2; } copy + 3 }",
    ));
    let function = &result.module.functions[0];
    assert!(!function.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| matches!(instruction, Instruction::LoadLocal { local, .. } if local.index() == 2)), "a common snapshot dominates both arms and their merge");
}
