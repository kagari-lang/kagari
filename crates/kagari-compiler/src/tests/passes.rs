mod enums;

use crate::{
    bytecode::compact_emit,
    source::{lower::instances::MirLoweringOptions, program::lower_program_with_demands},
    tests::{
        common::{self, lower_root},
        standard,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactProgram, Origin},
    verify::VerifiedCompactProgram,
    wire,
    word::{
        DecodedInstruction, Opcode, Operands,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::{ids::FunctionRef, operations::BinaryOp};
use kagari_mir::{
    function::MirFunction,
    instruction::{CallTarget, Constant, Instruction, Terminator},
    passes::{OptLevel, PassOptions, PassResult, optimize},
    program::optimize_program,
    verify::{MirVerificationErrorKind, VerifiedMirModule},
};
use kagari_runtime::error::RuntimeErrorKind;
use kagari_sema::program::CheckedProgram;
use kagari_types::arithmetic::OverflowPolicy;

fn compile(input: &CheckedProgram, level: OptLevel) -> (VerifiedMirModule, VerifiedCompactProgram) {
    let cancel = CancellationToken::default();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    let mir = lower_program_with_demands(&common::compilation(input), &options, None).unwrap();
    let root = mir
        .modules()
        .iter()
        .find(|module| &module.identity == mir.root())
        .unwrap();
    let emitted = compact_emit::emit_with_level(&mir, level, &cancel).unwrap();
    let bytes = wire::encode(&emitted, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    (root.clone(), verified)
}

fn checked(source: &str) -> VerifiedMirModule {
    lower_root(&common::program_ok(source), &Default::default()).unwrap()
}

fn compiled_body<'a>(
    module: &'a VerifiedMirModule,
    verified: &'a VerifiedCompactProgram,
    name: &str,
) -> (&'a MirFunction, &'a [DecodedInstruction]) {
    let function = module.functions.iter().find(|f| f.name == name).unwrap();
    let index = verified
        .program()
        .functions
        .iter()
        .position(|body| body.identity == function.instance)
        .unwrap();
    (
        function,
        verified.instructions(FunctionRef::new(index)).unwrap(),
    )
}

fn optimized(module: VerifiedMirModule) -> PassResult {
    optimize(
        module,
        OverflowPolicy::Checked,
        &Default::default(),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn scalar_folding_removes_dead_paths_and_rebuilds_verified_metadata() {
    let input = common::program_ok("fn main() -> i32 { if 1 + 2 == 3 { 42 } else { 0 } }");
    let (original, before) = compile(&input, OptLevel::None);
    let result = optimized(original.clone());
    assert!(result.statistics.constants_folded >= 2);
    assert_eq!(result.statistics.branches_simplified, 1);

    let function = &result.module.functions[0];
    assert!(function.blocks.len() < original.functions[0].blocks.len());
    assert!(
        function
            .blocks
            .iter()
            .all(|block| !matches!(block.terminator, Some(Terminator::Branch { .. })))
    );
    let mut operations = function.blocks.iter().flat_map(|block| &block.instructions);
    assert!(matches!(
        operations.next(),
        Some(Instruction::LoadConst {
            constant: Constant::I32(42),
            ..
        })
    ));
    assert!(operations.next().is_none());
    let (_, after) = compile(&input, OptLevel::Release);
    let words = |program: &CompactProgram| {
        program
            .functions
            .iter()
            .find(|body| body.identity == function.instance)
            .unwrap()
            .words
            .len()
    };
    assert!(words(after.program()) < words(before.program()));
    let cancel = CancellationToken::default();
    let linked = standard::engine(&cancel).link(after, &cancel).unwrap();
    let value = linked
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(value.scalar::<i32>(), Some(42));
    for block in &function.blocks {
        assert_eq!(block.instructions.len(), block.instruction_spans.len());
        assert_eq!(block.instructions.len(), block.instruction_scopes.len());
    }
    assert_eq!(function.debug.source, original.functions[0].debug.source);
}

#[test]
fn folded_branch_preserves_private_loop_promotion_and_capture_evidence() {
    let input = common::program_ok(include_str!(
        "../../tests/fixtures/folded-branch-promotion.kgr"
    ));
    let (module, verified) = compile(&input, OptLevel::Release);
    let work = |name: &str| {
        let (function, compact) = compiled_body(&module, &verified, name);
        let mut mir_counts = [0; 3];
        for op in function.blocks.iter().flat_map(|block| &block.instructions) {
            match op {
                Instruction::MakeStruct { .. } => mir_counts[0] += 1,
                Instruction::ReadAggregateField { .. } => mir_counts[1] += 1,
                Instruction::MakeClosure { .. } => mir_counts[2] += 1,
                _ => {}
            }
        }
        let compact_counts = [
            Opcode::MakeStruct,
            Opcode::GetStructFieldScalar,
            Opcode::MakeClosure,
        ]
        .map(|opcode| compact.iter().filter(|op| op.opcode == opcode).count());
        (mir_counts, compact_counts)
    };
    let baseline = work("sum");
    let folded = work("folded");
    let (escape, compact_escape) = work("escape");
    let (entry, compact_entry) = work("main");
    assert_eq!((escape[0], compact_escape[0]), (1, 1));
    assert_eq!((entry[2], compact_entry[2]), (1, 1));

    let cancel = CancellationToken::default();
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let mut runtime = linked.runtime(Default::default());
    assert_eq!(runtime.run_entry(&cancel).unwrap().scalar::<i32>(), Some(9));
    for name in ["sum", "folded"] {
        let sum = linked.bind::<(i32,), i32>(name).unwrap();
        for (n, expected) in [(0, 0), (50_003, 1_250_225_009)] {
            assert_eq!(
                runtime.call_with_cancel(sum, (n,), &cancel).unwrap(),
                expected,
                "{name}({n})"
            );
        }
    }
    assert_eq!(baseline, ([0; 3], [0; 3]));
    assert_eq!(
        folded, baseline,
        "MIR and Compact [construct, read, capture]"
    );
}

#[test]
fn checked_division_reuses_only_a_dominating_result_across_a_call() {
    let source = include_str!("../../tests/fixtures/checked-scalar-reuse.kgr");
    let (module, verified) = compile(&common::program_ok(source), OptLevel::Release);
    let work = |name| {
        let (function, compact) = compiled_body(&module, &verified, name);
        let divisions = function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|op| {
                matches!(
                    op,
                    Instruction::Binary {
                        op: BinaryOp::Div,
                        ..
                    }
                )
            })
            .count();
        let pcs = compact
            .iter()
            .filter_map(|op| {
                matches!(
                    op.operands,
                    Operands::Numeric {
                        op: NumericOp::Binary {
                            op: NumericBinaryOp::Div,
                            ..
                        },
                        ..
                    }
                )
                .then_some(op.start_pc)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            compact
                .iter()
                .filter(|op| op.opcode == Opcode::CallDirect)
                .count(),
            1,
            "{name}"
        );
        assert_eq!(divisions, pcs.len(), "{name}");
        pcs
    };
    let before = work("before");
    let across = work("across");
    let bypass = work("bypass");
    assert_eq!(work("changed").len(), 2);
    assert_eq!(bypass.len(), 2);
    let cancel = CancellationToken::default();
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let mut actor = linked.runtime(Default::default());
    let count = linked.bind::<(), i32>("count").unwrap();
    for name in ["before", "across"] {
        let f = linked.bind::<(i32, i32), i32>(name).unwrap();
        assert_eq!(actor.call_with_cancel(f, (16, 3), &cancel).unwrap(), 11);
    }
    let f = linked.bind::<(i32, i32), i32>("across").unwrap();
    for args in [(1, 0), (i32::MIN, -1)] {
        let trap = actor.call_with_cancel(f, args, &cancel).unwrap_err();
        assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
        let at = trap.location().unwrap();
        assert_eq!(at.word_pc(), across[0]);
        let first = source.find("fn across").unwrap();
        assert_eq!(
            at.source().unwrap().span().start as usize,
            first + source[first..].find("x / y").unwrap()
        );
    }
    assert_eq!(actor.call_with_cancel(count, (), &cancel).unwrap(), 2);
    let trap = actor
        .call_with_cancel(f, (i32::MAX, 1), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        trap.location().unwrap().function().declaration.name(),
        Some("add")
    );
    assert_eq!(actor.call_with_cancel(count, (), &cancel).unwrap(), 3);
    let branch = linked.bind::<(i32, i32, bool), i32>("bypass").unwrap();
    let trap = actor
        .call_with_cancel(branch, (1, 0, false), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(trap.location().unwrap().word_pc(), bypass[1]);
    let changed = linked.bind::<(i32,), i32>("changed").unwrap();
    assert_eq!(actor.call_with_cancel(changed, (3,), &cancel).unwrap(), 8);
    assert_eq!(before.len(), 1);
    assert_eq!(
        across.len(),
        before.len(),
        "checked divisions across the call"
    );
}

#[test]
fn signed_cutoff_preserves_the_limit_and_uses_a_strict_comparison_when_possible() {
    let source = include_str!("../../tests/fixtures/signed-cutoff.kgr");
    let (module, verified) = compile(&common::program_ok(source), OptLevel::Release);
    let cutoff = |name| {
        let (function, compact) = compiled_body(&module, &verified, name);
        let strict = function
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|op| {
                matches!(
                    op,
                    Instruction::Binary {
                        op: BinaryOp::Lt,
                        ..
                    }
                )
            });
        let bound = compact.iter().find_map(|op| match op.operands {
            Operands::CompareBranchImm { imm, .. } => Some(imm),
            _ => None,
        });
        (strict, bound)
    };
    let strict = cutoff("strict");
    let inclusive = cutoff("inclusive");
    let cancel = CancellationToken::default();
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let mut actor = linked.runtime(Default::default());
    let maximum = linked.bind::<(i32,), bool>("maximum").unwrap();
    let narrow = linked.bind::<(i8,), bool>("narrow").unwrap();
    assert!(actor.call_with_cancel(narrow, (i8::MAX,), &cancel).unwrap());
    for n in [i32::MIN, 1, 2, i32::MAX] {
        assert!(actor.call_with_cancel(maximum, (n,), &cancel).unwrap());
        for name in ["strict", "inclusive"] {
            let test = linked.bind::<(i32,), i32>(name).unwrap();
            assert_eq!(
                actor.call_with_cancel(test, (n,), &cancel).unwrap(),
                if n < 2 { n } else { 0 }
            );
        }
    }
    assert_eq!(strict, (true, Some(2)));
    assert_eq!(inclusive, strict, "MIR strict predicate and Compact bound");
}

#[test]
fn statement_stops_follow_build_policy_without_changing_values_or_trap_effects() {
    let source = include_str!("../../tests/fixtures/debug-optimized-observations.kgr");
    let input = common::program_ok(source);
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Debug, OptLevel::Release] {
        let (module, verified) = compile(&input, level);
        let observe = module
            .functions
            .iter()
            .find(|f| f.name == "observe")
            .unwrap();
        let body = verified
            .program()
            .functions
            .iter()
            .find(|body| body.identity == observe.instance)
            .unwrap();
        for statement in ["record.value", "record", "first", "1 + 2"] {
            let start = source.find(&format!("    {statement};")).unwrap() + 4;
            let expected = start as u32..(start + statement.len()) as u32;
            let stop = body.debug.origins.iter().find(
                |point| matches!(&point.origin, Origin::Source { span, .. } if *span == expected),
            );
            assert_eq!(
                stop.is_some(),
                level != OptLevel::Release,
                "{level:?}: {statement}"
            );
            if let Some(stop) = stop {
                for name in ["record", "first"] {
                    assert!(
                        body.debug
                            .locals
                            .iter()
                            .any(|watch| watch.name == name && watch.pcs.contains(&stop.pc)),
                        "{level:?}: missing {name} at {statement}"
                    );
                }
            }
        }
        if level == OptLevel::Release {
            let field_loads = observe
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter(|op| matches!(op, Instruction::ReadAggregateField { .. }))
                .count();
            assert_eq!(field_loads, 1);
            assert!(!body.debug.locals.iter().any(|watch| watch.name == "first"));
        }
        let program = standard::engine(&cancel).link(verified, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(4));
        let divide = program.bind::<(i32,), ()>("divide").unwrap();
        let effects = program.bind::<(), i32>("effects").unwrap();
        let trap = actor.call_with_cancel(divide, (0,), &cancel).unwrap_err();
        assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
        let location = trap.location().unwrap();
        assert_eq!(location.function().declaration.name(), Some("divide"));
        let span = location.source().unwrap().span();
        assert_eq!(
            &source[span.start as usize..span.end as usize],
            "10 / divisor"
        );
        assert_eq!(actor.call_with_cancel(effects, (), &cancel).unwrap(), 1);
        actor.call_with_cancel(divide, (2,), &cancel).unwrap();
        assert_eq!(actor.call_with_cancel(effects, (), &cancel).unwrap(), 3);
    }
}

#[test]
fn checked_traps_calls_and_allocations_are_not_discarded() {
    let cancel = CancellationToken::default();
    for expression in [
        "2147483647 + 1",
        "1 / 0",
        "1i8 << -1",
        "127i8 + 1i8",
        "18446744073709551615u64 + 1u64",
    ] {
        let source = format!("fn main() {{ {expression}; }}");
        let input = common::program_ok(&source);
        let (_, verified) = compile(&input, OptLevel::Release);
        let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
        let Err(trap) = linked.runtime(Default::default()).run_entry(&cancel) else {
            panic!("discarded result suppressed trap: {expression}");
        };
        assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap, "{expression}");
        let span = trap.location().unwrap().source().unwrap().span();
        assert_eq!(&source[span.start as usize..span.end as usize], expression);
    }
    let source = "fn touch() {} fn main() { touch(); [1, 2]; }";
    let result = optimized(checked(source));
    let main = result
        .module
        .functions
        .iter()
        .find(|f| f.name == "main")
        .unwrap();
    let effects = main
        .blocks
        .iter()
        .flat_map(|block| block.instructions.iter().zip(&block.instruction_spans))
        .filter_map(|(op, span)| {
            let site = &source[span.start..span.end];
            match op {
                Instruction::Call {
                    callee: CallTarget::Function(id),
                    ..
                } => Some((result.module.functions[id.index()].name.as_str(), site)),
                Instruction::MakeArray { .. } => Some(("array", site)),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(effects, [("touch", "touch()"), ("array", "[1, 2]")]);
}

#[test]
fn compaction_reseals_multiple_blocks_with_exact_call_provenance() {
    let original = checked(
        "fn touch(value: i32) {} fn main(flag: bool) { 101; 102; touch(1); if flag { 201; touch(2); 202; touch(3); } else { 301; 302; touch(4); } }",
    );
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
            OverflowPolicy::Checked,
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
            OverflowPolicy::Checked,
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
            OverflowPolicy::Checked,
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
fn unused_raw_unsigned_addition_retains_only_the_checked_trap() {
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
    let input = common::verify_edited(raw).unwrap();
    let wrapping = optimize(
        input.clone(),
        OverflowPolicy::Wrapping,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(
        !wrapping.module.functions[0].blocks[0]
            .instructions
            .iter()
            .any(|op| matches!(op, Instruction::Binary { .. }))
    );
    let result = optimized(input);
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
fn discarded_runtime_operations_keep_independent_failures_when_wrapping() {
    for (ty, expression, retained) in [
        ("i32", "x * 3", false),
        ("i64", "-x", false),
        ("u64", "x - 1u64", false),
        ("i8", "x + 1i8", true),
        ("i32", "x / x", true),
        ("i32", "x % x", true),
        ("u64", "x << x", true),
    ] {
        let source = format!("fn main(x: {ty}) {{ {expression}; }}");
        let result = optimize(
            checked(&source),
            OverflowPolicy::Wrapping,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        let body = &result.module.functions[0];
        let sites: Vec<_> = body
            .blocks
            .iter()
            .flat_map(|b| b.instructions.iter().zip(&b.instruction_spans))
            .filter(|(op, _)| {
                matches!(
                    op,
                    Instruction::Unary { .. }
                        | Instruction::Binary { .. }
                        | Instruction::Numeric { .. }
                )
            })
            .map(|(_, span)| &source[span.start..span.end])
            .collect();
        assert_eq!(
            sites,
            if retained { vec![expression] } else { vec![] },
            "{source}"
        );
    }
}

#[test]
fn pass_limits_and_cancellation_do_not_publish_partial_modules() {
    let source = (0..128)
        .map(|index| format!("pub fn f{index}() -> i32 {{ 1 + 2 }}\n"))
        .collect::<String>();
    let independent = checked(&source);
    let bounded = optimize(
        independent,
        OverflowPolicy::Checked,
        &PassOptions {
            max_work: 1024,
            ..Default::default()
        },
        &Default::default(),
    )
    .unwrap();
    assert_eq!(bounded.module.functions.len(), 128);
    assert_eq!(bounded.statistics.constants_folded, 128);

    let original = checked("fn main() -> i32 { 1 + 2 }");
    let error = optimize(
        original.clone(),
        OverflowPolicy::Checked,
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
        optimize(
            original,
            OverflowPolicy::Checked,
            &Default::default(),
            &cancel
        )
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
        ("fn main() -> u8 { 255u8 << 9 }", Constant::I64(254)),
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
fn wrapping_folds_static_initializers_at_declared_width_and_keeps_the_recipe() {
    let options = MirLoweringOptions {
        overflow: OverflowPolicy::Wrapping,
        ..Default::default()
    };
    for (source, expected) in [
        (
            "static val N: i8 = 127i8 + 1i8; fn main() -> i8 { N }",
            Constant::I32(-128),
        ),
        (
            "static val N: u8 = 0u8 - 1u8; fn main() -> u8 { N }",
            Constant::I64(255),
        ),
        (
            "static val N: i32 = -(-2147483647 - 1); fn main() -> i32 { N }",
            Constant::I32(i32::MIN),
        ),
        (
            "static val N: u64 = 18446744073709551615u64 * 2u64; fn main() -> u64 { N }",
            Constant::U64(u64::MAX - 1),
        ),
    ] {
        let checked = common::program_ok(source);
        let original =
            lower_program_with_demands(&common::compilation(&checked), &options, None).unwrap();
        let recipe = original
            .update_evidence()
            .bodies
            .iter()
            .find(|body| body.requirement.origin.declaration.name() == Some("N"))
            .unwrap();
        let identity = recipe.requirement.origin.clone();
        let code = recipe.initializer_code.clone().unwrap();
        let mir = optimize_program(
            original.into_unverified(),
            &PassOptions::default(),
            &options.cancel,
        )
        .unwrap();
        let binding = mir.function(&identity).unwrap();
        let function = &mir.modules()[binding.module].functions[binding.function.index()];
        let block = &function.blocks[function.entry.index()];
        let Some(Terminator::Return(Some(value))) = block.terminator else {
            panic!("initializer return: {source}")
        };
        assert!(
            block.instructions.iter().any(|instruction| matches!(
                instruction, Instruction::LoadConst { dst, constant }
                    if *dst == value && *constant == expected
            )),
            "{source}"
        );
        // Emit without bytecode optimizations. The folded policy belongs to the program.
        let compact = common::source_free_compact(&mir, &options.cancel);
        assert_eq!(compact.program().overflow, OverflowPolicy::Wrapping);
        let projected = mir
            .update_evidence()
            .bodies
            .iter()
            .find(|b| b.requirement.origin == identity)
            .unwrap();
        assert!(
            compact
                .program()
                .reload
                .as_ref()
                .unwrap()
                .recipes
                .iter()
                .any(|recipe| {
                    let cell = &compact.program().modules[recipe.cell.owner.index()].statics
                        [recipe.cell.index as usize];
                    cell.contract.name == "N" && !recipe.direct.is_empty()
                })
        );
        assert_eq!(projected.initializer_code.as_ref(), Some(&code));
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
    let cancel = CancellationToken::default();
    let input = common::program_ok("fn main() -> f64 { 1.25 + 2.5 }");
    let (_, verified) = compile(&input, OptLevel::Release);
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let value = linked
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(value.scalar::<f64>(), Some(3.75));

    let source = "fn main(value: i8) { value as i32; }";
    let (module, _) = compile(&common::program_ok(source), OptLevel::Release);
    let body = &module.functions[0];
    assert!(body.blocks.iter().any(|block| {
        block
            .instructions
            .iter()
            .zip(&block.instruction_spans)
            .any(|(op, span)| {
                matches!(op, Instruction::Convert { .. })
                    && op.effects().may_trap
                    && &source[span.start..span.end] == "value as i32"
            })
    }));
}

#[test]
fn local_snapshots_preserve_debug_homes_and_merge_only_agreeing_values() {
    let source = include_str!("../../tests/fixtures/debug-local-snapshots.kgr");
    let input = common::program_ok(source);
    let original = lower_root(&input, &Default::default()).unwrap();
    let result = optimized(original.clone());
    assert!(result.statistics.copies_removed > 0);
    assert!(result.statistics.constants_reused > 0);
    let homes = |module: &VerifiedMirModule| {
        module
            .functions
            .iter()
            .flat_map(|function| {
                function.blocks.iter().flat_map(move |block| {
                    block
                        .instructions
                        .iter()
                        .enumerate()
                        .filter_map(move |(i, op)| {
                            let Instruction::StoreLocal { local, .. } = op else {
                                return None;
                            };
                            Some((
                                function.id,
                                *local,
                                block.instruction_spans[i],
                                block.instruction_scopes[i],
                            ))
                        })
                })
            })
            .collect::<Vec<_>>()
    };
    let cancel = CancellationToken::default();
    for level in [OptLevel::Debug, OptLevel::Release] {
        let (module, verified) = compile(&input, level);
        let function = |name: &str| module.functions.iter().find(|f| f.name == name).unwrap();
        let sum = function("accumulate");
        let operations = sum
            .blocks
            .iter()
            .flat_map(|block| block.instructions.iter().zip(&block.instruction_spans));
        for expression in ["old % 7", "old + 1"] {
            assert!(
                operations.clone().any(|(op, span)| op.effects().may_trap
                    && &source[span.start..span.end] == expression),
                "{level:?}: {expression}"
            );
        }
        if level == OptLevel::Debug {
            assert!(!homes(&original).is_empty());
            assert_eq!(homes(&module), homes(&original));
            for (literal, expected) in [(7, "7"), (1, "1")] {
                assert!(operations.clone().any(|(op, span)| {
                    matches!(op, Instruction::LoadConst { constant: Constant::I32(n), .. } if *n == literal)
                        && &source[span.start..span.end] == expected
                }));
            }
        }
        let agreed = function("agreed");
        let copy = agreed
            .debug
            .locals
            .iter()
            .find(|local| local.name == "copy")
            .unwrap()
            .local;
        assert!(
            !agreed
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .any(|op| matches!(op, Instruction::LoadLocal { local, .. } if *local == copy)),
            "{level:?}: a common snapshot dominates both arms and their merge"
        );

        let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
        let mut actor = linked.runtime(Default::default());
        let accumulate = linked.bind::<(i32,), i32>("accumulate").unwrap();
        assert_eq!(
            actor.call_with_cancel(accumulate, (0,), &cancel).unwrap(),
            0
        );
        assert_eq!(
            actor.call_with_cancel(accumulate, (10,), &cancel).unwrap(),
            24
        );
        for (name, then_value, else_value) in [
            ("agreed", 13, 13),
            ("divergent", 14, 15),
            ("across_call", 13, 13),
        ] {
            let choose = linked.bind::<(bool, i32), i32>(name).unwrap();
            assert_eq!(
                actor.call_with_cancel(choose, (true, 10), &cancel).unwrap(),
                then_value
            );
            assert_eq!(
                actor
                    .call_with_cancel(choose, (false, 10), &cancel)
                    .unwrap(),
                else_value
            );
        }
    }
}
