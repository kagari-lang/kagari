use super::source::replace;
use crate::{
    bytecode::compact_emit::{
        emit_with_level,
        fusion::{Fusions, LoopOperand, Selected, TailKind},
        liveness::intervals,
        slots::{Edges, Slots},
    },
    source::{lower::instances::MirLoweringOptions, program::lower_program},
    tests::common,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactProgram, ConstantOperand, Origin},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_core_source::include_foundation;
use kagari_exec::{ids::FunctionRef, operations::BinaryOp};
use kagari_mir::{
    function::{MirFunction, MirTemp},
    ids::TempId,
    instruction::{Constant, Instruction, MirValue, Terminator},
    passes::OptLevel,
    program::VerifiedMirProgram,
    verify::verify_mir,
};
use kagari_runtime::{
    compact::{ArrayRoot, CompactProviders, DebugPoint, DriveStatus},
    error::RuntimeErrorKind::{IndexOutOfBounds, ScriptTrap},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{assert_matches, fmt::Write, sync::Arc};

const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-branches.kgr");

fn authored_mir(level: OptLevel, cancel: &CancellationToken) -> VerifiedMirProgram {
    lower_branches(SOURCE, level, cancel)
}

fn lower_branches(text: &str, level: OptLevel, cancel: &CancellationToken) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-branches.kgr", text));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = common::compilation(&checked);
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    lower_program(&input, &options).unwrap()
}

#[test]
fn range_loops_select_scalar_mir_after_substitution_and_preserve_erasure() {
    let cancel = CancellationToken::default();
    let text = include_str!("../../../../tests/fixtures/compact-ranges.kgr");
    let scalar_or_range =
        |ty: &Ty| matches!(ty.kind(), TyKind::Builtin(_)) || binding::bounded_range(ty).is_some();
    for level in [OptLevel::None, OptLevel::Debug, OptLevel::Release] {
        let mir = lower_branches(text, level, &cancel);
        let product = emit_with_level(&mir, level, &cancel).unwrap();
        let verified = VerifiedCompactProgram::new(product, &cancel).unwrap();
        let mut selected = [0; 4];
        for (index, body) in verified.program().functions.iter().enumerate() {
            if body.identity.module() != mir.root() {
                continue;
            }
            let code = verified.instructions(FunctionRef::new(index)).unwrap();
            let calls = code
                .iter()
                .filter_map(|op| match op.operands {
                    Operands::CallDirect { target, .. } => verified
                        .function(FunctionRef::new(target as usize))
                        .unwrap()
                        .identity
                        .declaration
                        .name(),
                    Operands::CallInterface { .. } => Some("interface"),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let (integer, names): (_, &[&str]) = match body.identity.declaration.name() {
                Some("fold") => match body.signature.params[0].kind() {
                    TyKind::ValueStruct(_) => {
                        selected[0] += 1;
                        (BuiltinType::I32, &["source", "total", "n"])
                    }
                    TyKind::Array(_) => {
                        selected[1] += 1;
                        assert_eq!(calls, ["iter", "next"]);
                        continue;
                    }
                    TyKind::Trait(_) => {
                        selected[2] += 1;
                        assert_eq!(calls, ["interface", "next"]);
                        continue;
                    }
                    other => panic!("unexpected fold input {other:?}"),
                },
                Some("closed") => {
                    selected[3] += 1;
                    (BuiltinType::U64, &["start", "end", "total", "n"])
                }
                _ => continue,
            };
            let source = mir
                .modules()
                .iter()
                .flat_map(|module| &module.functions)
                .find(|f| f.instance == body.identity)
                .unwrap();
            assert!(source.blocks.iter().any(|block| {
                block.parameters.iter().any(|param| {
                    source.semantic.registers[&param.temp.index()] == Ty::builtin(integer)
                })
            }));
            assert!(
                source
                    .blocks
                    .iter()
                    .flat_map(|block| &block.instructions)
                    .all(|op| !matches!(op, Instruction::Call { .. }))
            );
            assert!(
                source
                    .semantic
                    .registers
                    .values()
                    .chain(source.semantic.locals.values())
                    .all(scalar_or_range)
            );
            assert!(
                source
                    .debug
                    .locals
                    .iter()
                    .all(|local| names.contains(&local.name.as_str()))
            );
            assert!(calls.is_empty(), "{level:?} {calls:?}");
            assert!(
                body.refs
                    .iter()
                    .all(|slot| scalar_or_range(slot.semantic_type()))
            );
            assert!(
                body.debug
                    .locals
                    .iter()
                    .all(|local| names.contains(&local.name.as_str()))
            );
            if level != OptLevel::Release {
                assert!(body.debug.locals.iter().any(|local| local.name == "n"));
            }
            assert!(code.iter().any(|op| matches!(
                op.opcode,
                Opcode::JumpBack | Opcode::JumpBackLong | Opcode::ForLoopI32
            )));
        }
        assert_eq!(selected, [1; 4]);
    }
}

#[test]
fn source_match_and_compare_have_verified_fused_and_unfused_routes() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(OptLevel::None, &cancel);
    let baseline = emit_with_level(&mir, OptLevel::None, &cancel).unwrap();
    let baseline = VerifiedCompactProgram::new(baseline, &cancel).unwrap();
    let product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let bytes = wire::encode(&product, &cancel).unwrap();
    let fused =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let choose = function(&product, "choose");
    let guarded = function(&product, "guarded");
    let code = fused.instructions(choose).unwrap();
    let dispatch = instruction(code, Opcode::Switch);
    let Operands::Index { index, .. } = dispatch.operands else {
        unreachable!()
    };
    let table = fused.switch_table(choose, index).unwrap();
    assert_eq!(table.cases.len(), 3);
    let module = &product.modules[product.root.index()];
    let value_at_arm = |offset: i32| {
        assert!(offset > 0);
        let mut pc = dispatch.start_pc + offset as usize;
        // The case can enter its arm directly or through the original empty
        // pattern-success block. Each arm starts by loading its result literal.
        for _ in 0..2 {
            let op = code.iter().find(|op| op.start_pc == pc).unwrap();
            match (op.opcode, op.operands) {
                (
                    Opcode::Jump | Opcode::JumpLong | Opcode::JumpBack | Opcode::JumpBackLong,
                    Operands::Jump { offset },
                ) => {
                    pc = (pc as i64 + offset) as usize;
                }
                (Opcode::LoadConst, Operands::Index { index, .. }) => {
                    return module.constants[index as usize].value.clone();
                }
                (Opcode::LoadImmI, Operands::Imm { imm, .. }) => {
                    return ConstantOperand::I32(imm);
                }
                _ => break,
            }
        }
        panic!("switch does not reach a source arm")
    };
    for (case, (choice, value)) in table.cases.iter().zip([(7, 11), (-2, 22), (19, 33)]) {
        assert_eq!(case.choice.ty, BuiltinType::I32);
        assert_eq!(case.choice.value, ConstantOperand::I32(choice));
        assert_eq!(value_at_arm(case.offset), ConstantOperand::I32(value));
    }
    assert_eq!(value_at_arm(table.default), ConstantOperand::I32(44));
    assert!(
        baseline
            .instructions(choose)
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::EqI32)
    );
    assert!(!code.iter().any(|op| op.opcode == Opcode::EqI32));
    assert!(
        !fused
            .instructions(guarded)
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::Switch)
    );
    for (name, opcode) in [
        ("less", Opcode::JumpIfLtI32),
        ("less_small", Opcode::JumpIfLtI32Imm),
    ] {
        let body = function(&product, name);
        assert!(
            baseline
                .instructions(body)
                .unwrap()
                .iter()
                .any(|op| op.opcode == Opcode::LtI32)
        );
        let code = fused.instructions(body).unwrap();
        let op = instruction(code, opcode);
        assert!(
            matches!(op.operands, Operands::CompareBranch { invert: true, offset, .. } | Operands::CompareBranchImm { invert: true, offset, .. } if offset > 0)
        );
        assert!(!code.iter().any(|op| op.opcode == Opcode::LtI32));
    }
}

#[test]
fn shared_switch_keys_remain_available_as_arm_results() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(OptLevel::Release, &cancel);
    let compact = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let bytes = wire::encode(&compact, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let id = function(verified.program(), "shared_keys");
    let code = verified.instructions(id).unwrap();
    let mut tables = code.iter().filter(|op| op.opcode == Opcode::Switch);
    let dispatch = tables.next().expect("complete literal switch");
    assert!(tables.next().is_none());
    assert!(
        !code
            .iter()
            .any(|op| matches!(op.opcode, Opcode::EqI32 | Opcode::JumpIfEqI32))
    );
    let Operands::Index { index, .. } = dispatch.operands else {
        unreachable!()
    };
    let table = verified.switch_table(id, index).unwrap();
    assert!(
        table
            .cases
            .iter()
            .map(|c| &c.choice.value)
            .eq([0, 2, 3, 5, 6, 7].map(ConstantOperand::I32).iter())
    );

    // Keys 2 and 5 each supply a result after their original test was
    // skipped. Neither can clobber the selector, key 7 or the other key.
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(verified, &cancel)
        .unwrap();
    let mut runtime = program.runtime(Default::default());
    let choose = program.bind::<(i32,), i32>("shared_keys").unwrap();
    for (input, expected) in [
        (-8, 0),
        (-7, 7),
        (-6, 0),
        (-5, 19),
        (-4, 2),
        (-2, 23),
        (-1, 5),
        (0, 17),
        (i32::MAX - 7, 0),
    ] {
        assert_eq!(
            runtime.call_with_cancel(choose, (input,), &cancel).unwrap(),
            expected
        );
    }
}

#[test]
fn integer_branches_preserve_signed_order_without_complementing_nan() {
    let cancel = CancellationToken::default();
    // Expected results for less, equal, greater and unordered operands.
    let cases = [
        ("==", Opcode::JumpIfEqI32, [0, 1, 0, 0]),
        ("!=", Opcode::JumpIfEqI32, [1, 0, 1, 1]),
        ("<", Opcode::JumpIfLtI32, [1, 0, 0, 0]),
        ("<=", Opcode::JumpIfLtI32, [1, 1, 0, 0]),
        (">", Opcode::JumpIfLtI32, [0, 0, 1, 0]),
        (">=", Opcode::JumpIfLtI32, [0, 1, 1, 0]),
    ];
    let mut text = String::from("use core::cmp::{PartialEq, PartialOrd};\n");
    for (i, (op, ..)) in cases.iter().enumerate() {
        for ty in ["i32", "f64"] {
            writeln!(text, "pub fn test_{ty}_{i}(a: {ty}, b: {ty}) -> i32 {{ if a {op} b {{ 1 }} else {{ 0 }} }}").unwrap();
        }
    }
    text.push_str("pub fn not_less(a: f64, b: f64) -> i32 { if !(a < b) { 1 } else { 0 } }\n");
    let bounds = [(-128, Opcode::JumpIfLtI32Imm), (128, Opcode::JumpIfLtI32)];
    for (i, (bound, _)) in bounds.iter().enumerate() {
        writeln!(
            text,
            "pub fn bound_{i}(a: i32) -> i32 {{ if {bound} <= a {{ 1 }} else {{ 0 }} }}"
        )
        .unwrap();
    }
    let mir = lower_branches(&text, OptLevel::Release, &cancel);
    let product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product, &cancel).unwrap();
    for (i, (_, opcode, _)) in cases.iter().enumerate() {
        let id = function(verified.program(), &format!("test_i32_{i}"));
        let code = verified.instructions(id).unwrap();
        instruction(code, *opcode);
        assert!(!code.iter().any(|op| op.opcode == Opcode::NumericBinary));
        let id = function(verified.program(), &format!("test_f64_{i}"));
        instruction(verified.instructions(id).unwrap(), Opcode::NumericBinary);
    }
    let negated = function(verified.program(), "not_less");
    let code = verified.instructions(negated).unwrap();
    instruction(code, Opcode::NumericBinary);
    assert!(!code.iter().any(|op| op.opcode == Opcode::NumericUnary));
    for (i, (_, opcode)) in bounds.iter().enumerate() {
        let id = function(verified.program(), &format!("bound_{i}"));
        instruction(verified.instructions(id).unwrap(), *opcode);
    }
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(verified, &cancel)
        .unwrap();
    let mut runtime = program.runtime(Default::default());
    let not_less = program.bind::<(f64, f64), i32>("not_less").unwrap();
    for (rhs, expected) in [(1.0, 0), (f64::NAN, 1)] {
        assert_eq!(
            runtime
                .call_with_cancel(not_less, (0.0, rhs), &cancel)
                .unwrap(),
            expected
        );
    }
    for (i, (bound, _)) in bounds.into_iter().enumerate() {
        let test = program.bind::<(i32,), i32>(&format!("bound_{i}")).unwrap();
        assert_eq!(
            runtime
                .call_with_cancel(test, (bound - 1,), &cancel)
                .unwrap(),
            0
        );
        assert_eq!(
            runtime.call_with_cancel(test, (bound,), &cancel).unwrap(),
            1
        );
    }
    for (i, (op, _, [less, equal, greater, unordered])) in cases.into_iter().enumerate() {
        let integer = program
            .bind::<(i32, i32), i32>(&format!("test_i32_{i}"))
            .unwrap();
        for (lhs, rhs, expected) in [
            (i32::MIN, i32::MAX, less),
            (i32::MAX, i32::MAX, equal),
            (i32::MAX, i32::MIN, greater),
        ] {
            assert_eq!(
                runtime
                    .call_with_cancel(integer, (lhs, rhs), &cancel)
                    .unwrap(),
                expected,
                "{lhs} {op} {rhs}"
            );
        }
        let float = program
            .bind::<(f64, f64), i32>(&format!("test_f64_{i}"))
            .unwrap();
        assert_eq!(
            runtime
                .call_with_cancel(float, (0.0, f64::NAN), &cancel)
                .unwrap(),
            unordered,
            "0 {op} NaN"
        );
    }
}

#[test]
fn compare_branch_rejects_backwards_bypass_of_poll() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(OptLevel::None, &cancel);
    let mut product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let id = function(&product, "less");
    let site = instruction(verified.instructions(id).unwrap(), Opcode::JumpIfLtI32);
    let Operands::CompareBranch {
        lhs, rhs, invert, ..
    } = site.operands
    else {
        unreachable!()
    };
    replace(
        &mut product.functions[id.index()],
        site,
        Operands::CompareBranch {
            lhs,
            rhs,
            invert,
            offset: -(site.start_pc as i64),
        },
    );
    assert_matches!(
        VerifiedCompactProgram::new(product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "backward transfer requires JumpBack",
            ..
        }
    );
}

#[test]
fn guarded_field_chain_runs_once_and_keeps_each_checked_iteration() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../../../tests/fixtures/compact-loop-reads.kgr");
    let mir = lower_branches(source, OptLevel::Release, &cancel);
    let product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let id = function(&product, "accumulate");
    let bytes = wire::encode(&product, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let code = verified.instructions(id).unwrap();
    for (opcode, expression) in [
        (Opcode::GetStructFieldRef, "player.cfg"),
        (Opcode::GetStructFieldScalar, "player.cfg.damage"),
    ] {
        let pc = instruction(code, opcode).start_pc;
        let Origin::Source { span, .. } = origin(&verified, id, pc) else {
            panic!("moved read lost its source")
        };
        assert_eq!(&source[span.start as usize..span.end as usize], expression);
    }
    let [index, multiply, add] = [Opcode::ArrayGetScalar, Opcode::MulI32, Opcode::AddI32]
        .map(|op| instruction(code, op).start_pc);
    // The first array read defines an i32 while its loop parameter is
    // still needed for the hit. It must not displace the incoming row.
    let find = verified
        .instructions(function(verified.program(), "find"))
        .unwrap();
    let first_read = find
        .iter()
        .position(|op| op.opcode == Opcode::ArrayGetScalar)
        .unwrap();
    assert!(
        !find[..first_read]
            .iter()
            .any(|op| op.opcode == Opcode::MoveScalar)
    );
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(verified, &cancel)
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let lookup = program.bind::<(i32, i32), i32>("lookup").unwrap();
    for (key, row) in [(9, 1), (7, 0), (8, -1)] {
        assert_eq!(actor.call(lookup, (2, key)).unwrap(), row);
    }
    let observe = program.bind_async::<(u64,), i32>("observe").unwrap();
    for (n, answer, fields) in [(0, 0, 0), (1, 7, 2), (2, 21, 2)] {
        let task = actor.submit_with_cancel(observe, (n,), &cancel).unwrap();
        let mut seen = (0, 0, 0);
        let status = actor
            .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
                if point.site(0).unwrap().function.declaration.name() == Some("accumulate") {
                    match point.opcode() {
                        Opcode::GetStructFieldRef | Opcode::GetStructFieldScalar => seen.0 += 1,
                        Opcode::ArrayGetScalar => seen.1 += 1,
                        Opcode::JumpBack | Opcode::JumpBackLong => seen.2 += 1,
                        _ => {}
                    }
                }
            })
            .unwrap();
        assert_eq!(status, DriveStatus::Idle);
        assert_eq!(task.outcome().unwrap().result().unwrap(), answer);
        assert_eq!(seen, (fields, n, n.saturating_sub(1)));
    }

    let record = program.bind::<(), ArrayRoot<i32>>("record").unwrap();
    let checked = program
        .bind::<(ArrayRoot<i32>, i32, u64, bool), i32>("checked")
        .unwrap();
    let saved = program.bind::<(ArrayRoot<i32>,), i32>("saved").unwrap();
    for (second, n, shorten, kind, pc, committed) in [
        (2, 3, false, IndexOutOfBounds, index, 21),
        // The original array would trap at multiplication. The shorter
        // replacement must instead fail at the index on the second trip.
        (i32::MAX, 2, true, IndexOutOfBounds, index, 7),
        (i32::MAX, 2, false, ScriptTrap, multiply, 7),
        (i32::MAX / 7, 2, false, ScriptTrap, add, 7),
    ] {
        let progress = actor.call(record, ()).unwrap();
        let error = actor
            .call(checked, (&progress, second, n, shorten))
            .unwrap_err();
        assert_eq!(error.kind(), kind);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("accumulate"));
        assert_eq!(at.word_pc(), pc);
        assert_eq!(actor.call(saved, (&progress,)).unwrap(), committed);
    }
    let replace = program.bind::<(), i32>("replace").unwrap();
    assert_eq!(
        actor.call(replace, ()).unwrap(),
        (7 + 1) + (11 + 2) + (11 + 3)
    );
}

#[test]
fn real_induction_tail_keeps_distinct_update_and_back_edge_origins() {
    let cancel = CancellationToken::default();
    for level in [OptLevel::None, OptLevel::Release] {
        let mir = authored_mir(level, &cancel);
        let baseline = VerifiedCompactProgram::new(
            emit_with_level(&mir, OptLevel::Debug, &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
        let product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
        let bytes = wire::encode(&product, &cancel).unwrap();
        let fused =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        for (name, add, compare, op, step, ty) in [
            (
                "counted",
                Opcode::AddI32,
                Opcode::LtI32,
                Opcode::ForLoopI32,
                1,
                BuiltinType::I32,
            ),
            (
                "counted_wide",
                Opcode::AddI64,
                Opcode::LtI64,
                Opcode::ForLoopI64,
                7,
                BuiltinType::I64,
            ),
        ] {
            let counted = function(&product, name);
            let unfused = baseline.instructions(counted).unwrap();
            let update = unfused.iter().filter(|op| op.opcode == add).nth(1).unwrap();
            let back_edge = instruction(unfused, Opcode::JumpBack);
            assert!(update.start_pc < instruction(unfused, compare).start_pc);
            assert!(instruction(unfused, compare).start_pc < back_edge.start_pc);
            let code = fused.instructions(counted).unwrap();
            let call = code
                .iter()
                .find(|site| site.opcode == op)
                .unwrap_or_else(|| {
                    panic!(
                        "missing {op:?} for {name} at {level:?}, update uses: {}",
                        induction_update_uses(source_body(&mir, name))
                    )
                });
            let Operands::ForLoop {
                index,
                limit,
                step: actual_step,
                offset,
            } = call.operands
            else {
                unreachable!()
            };
            let scalars = &fused.function(counted).unwrap().scalars;
            assert_ne!(index, limit);
            for operand in [index, limit] {
                assert_eq!(scalars[operand as usize].semantic_type(), &Ty::builtin(ty));
            }
            assert_eq!(actual_step, step);
            assert!(offset < 0);
            let head = (call.start_pc as i64 + offset) as usize;
            let head_instruction = code.iter().find(|op| op.start_pc == head).unwrap();
            assert_eq!(head_instruction.opcode, add);
            assert_eq!(
                origin(&fused, counted, head),
                origin(&baseline, counted, instruction(unfused, add).start_pc)
            );
            assert!(code.iter().any(|op| op.start_pc == call.next_pc));
            assert!(!code.iter().any(|op| op.opcode == compare));
            let checked_add = origin(&baseline, counted, update.start_pc);
            let poll = origin(&baseline, counted, back_edge.start_pc);
            assert_ne!(checked_add, poll, "the witness must require two origins");
            assert_eq!(origin(&fused, counted, call.start_pc), checked_add);
            assert_eq!(
                fused.for_loop_back_edge_origin(counted, call.start_pc),
                Some(poll)
            );
            let extension = call.for_loop_back_edge_origin_pc().unwrap();
            assert_eq!(origin(&fused, counted, extension), poll);
            assert_eq!(fused.for_loop_back_edge_origin(counted, extension), None);
            assert_eq!(
                baseline.for_loop_back_edge_origin(counted, back_edge.start_pc),
                None
            );
        }
        let wide_less = function(&product, "wide_less");
        let body = fused.function(wide_less).unwrap();
        let Operands::Abc { a, b, c } =
            instruction(fused.instructions(wide_less).unwrap(), Opcode::LtI64).operands
        else {
            unreachable!()
        };
        assert_eq!(
            [a, b, c].map(|reg| body.scalars[reg as usize].semantic_type().clone()),
            [BuiltinType::Bool, BuiltinType::I64, BuiltinType::I64].map(Ty::builtin)
        );
        let pretested = function(&product, "pretested");
        let ordinary = fused.instructions(pretested).unwrap();
        assert!(!ordinary.iter().any(|op| op.opcode == Opcode::ForLoopI32));
        instruction(ordinary, Opcode::JumpBack);
        if level == OptLevel::Release {
            for name in ["rotated", "rotated_literal"] {
                let code = fused.instructions(function(&product, name)).unwrap();
                let site = instruction(code, Opcode::ForLoopI32);
                assert!(
                    matches!(site.operands, Operands::ForLoop { index, limit, step: 1, offset } if index != limit && offset < 0)
                );
                if name == "rotated_literal" {
                    // The entry test can use 6 directly, but the loop still needs its slot.
                    let Operands::ForLoop { limit, .. } = site.operands else {
                        unreachable!()
                    };
                    assert!(code.iter().any(|op| matches!(
                        op.operands,
                        Operands::CompareBranchImm { imm: 6, .. }
                    )));
                    assert!(code.iter().any(
                        |op| matches!(op.operands, Operands::Imm { dst, imm: 6 } if dst == limit)
                    ));
                }
            }
            let body = source_body(&mir, "counted");
            assert_eq!(induction_update_uses(body), 2);
            check_shared_induction_literal(&mir, body.clone(), &cancel);
            let mut extra_use = body.clone();
            let sum = induction_update(&extra_use);
            let exit = extra_use
                .blocks
                .iter_mut()
                .find(|block| matches!(block.terminator, Some(Terminator::Return(Some(_)))))
                .unwrap();
            exit.terminator = Some(Terminator::Return(Some(sum)));
            assert_eq!(induction_update_uses(&extra_use), 3);
            let (fusions, _, _) = allocated_fusions(&mir, &extra_use, &cancel);
            assert!((0..extra_use.blocks.len()).all(|index| {
                !matches!(
                    fusions.tail(index).map(|tail| &tail.kind),
                    Some(TailKind::Loop { .. })
                )
            }));
            let retained = function(&product, "counted_retained");
            let code = fused.instructions(retained).unwrap();
            assert!(!code.iter().any(|op| op.opcode == Opcode::ForLoopI32));
            instruction(code, Opcode::JumpBack);
            let counted = function(&product, "counted_wide");
            let site = *instruction(fused.instructions(counted).unwrap(), Opcode::ForLoopI64);
            reject_forward_loop(product, counted, site, &cancel);
        }
    }
}

// Reuse the actual LICM preheader and latch. Feed the body add and the
// counter step through two copies, with the first copy also serving as limit.
fn check_shared_induction_literal(
    mir: &VerifiedMirProgram,
    mut body: MirFunction,
    cancel: &CancellationToken,
) {
    let entry = body.entry.index();
    let preheader = &mut body.blocks[entry];
    let one = preheader
        .instructions
        .iter()
        .find_map(|op| match op {
            Instruction::LoadConst {
                dst,
                constant: Constant::I32(1),
            } => Some(*dst),
            _ => None,
        })
        .expect("LICM should hoist the counter step");
    // Allocate in reverse order so resolution cannot assume numbering order.
    let [step, limit] = [(); 2].map(|()| {
        let temp = TempId::new(body.temps.len());
        body.temps.push(MirTemp { ty: one.ty });
        body.semantic
            .registers
            .insert(temp.index(), Ty::builtin(BuiltinType::I32));
        MirValue { temp, ty: one.ty }
    });
    for (dst, src) in [(limit, one), (step, limit)] {
        preheader.instructions.push(Instruction::Move { dst, src });
        preheader
            .instruction_scopes
            .push(preheader.terminator_scope.unwrap());
        preheader
            .instruction_spans
            .push(preheader.terminator_span.unwrap());
    }
    let (latch, block) = body
        .blocks
        .iter_mut()
        .enumerate()
        .find(|(_, block)| matches!(block.terminator, Some(Terminator::Branch { .. })))
        .unwrap();
    let [
        prefix @ ..,
        Instruction::LoadLocal { dst, .. },
        Instruction::Binary { rhs, .. },
    ] = block.instructions.as_mut_slice()
    else {
        panic!("expected counted limit and comparison");
    };
    assert_eq!(dst, rhs);
    let observed_limit = *dst;
    for op in prefix.iter_mut() {
        match op {
            Instruction::Binary { rhs, .. } | Instruction::Numeric { rhs: Some(rhs), .. } => {
                *rhs = step
            }
            _ => {}
        }
    }
    let end = prefix.len();
    block.instructions[end] = Instruction::Move {
        dst: observed_limit,
        src: limit,
    };
    let (fusions, slots, _) = allocated_fusions(mir, &body, cancel);
    let Some(TailKind::Loop {
        step: 1,
        index: LoopOperand::Value(old),
        limit: LoopOperand::Value(value),
        ..
    }) = fusions.tail(latch).map(|tail| &tail.kind)
    else {
        panic!("expected the promoted counter and shared limit");
    };
    assert_eq!(*value, limit);
    assert!(body.blocks[latch].parameters.contains(old));
    let sum = induction_update(&body);
    assert_eq!(slots.value(*old), slots.value(sum));
    assert_ne!(slots.value(*old), slots.value(limit));
    let mut retained = Vec::new();
    for (_, selected) in fusions.instructions(entry, &body.blocks[entry]) {
        if let Selected::Mir(op) = selected
            && let Some(value) = op.output()
            && [one, limit, step].contains(&value)
        {
            retained.push(value);
        }
    }
    assert_eq!(retained, [one, limit]);
    assert!(fusions.instructions(latch, &body.blocks[latch]).any(|(_, selected)| {
        matches!(selected, Selected::Immediate(imm) if matches!(imm.encode(0, 1), (Opcode::AddI32Imm, Operands::AluImm { imm: 1, .. })))
    }));

    // The exit needs the old value. The sum still has exactly the compare
    // and backedge uses, but its definition now interferes with the counter.
    let mut snapshot = body.clone();
    let exit = snapshot
        .blocks
        .iter_mut()
        .find(|block| matches!(block.terminator, Some(Terminator::Return(_))))
        .unwrap();
    exit.terminator = Some(Terminator::Return(Some(*old)));
    assert_eq!(induction_update_uses(&snapshot), 2);
    let (fallback, slots, _) = allocated_fusions(mir, &snapshot, cancel);
    assert_ne!(slots.value(*old), slots.value(sum));
    assert!(matches!(
        fallback.tail(latch).map(|tail| &tail.kind),
        Some(TailKind::Compare { .. })
    ));

    // A second loop-carried value now needs the live-through limit on the
    // continue edge. Even a tied counter must not bypass that assignment.
    let Some(Terminator::Branch { then_block, .. }) = body.blocks[latch].terminator else {
        unreachable!()
    };
    let transfer = then_block.index();
    assert!(fusions.skips(transfer));
    let total = body.blocks[latch]
        .parameters
        .iter()
        .position(|param| param != old)
        .unwrap();
    body.blocks[transfer].edge_arguments[0][total] = limit;
    let (fallback, slots, edges) = allocated_fusions(mir, &body, cancel);
    assert_eq!(slots.value(*old), slots.value(sum));
    assert_eq!(
        edges[transfer][0],
        [(
            slots.value(body.blocks[latch].parameters[total]),
            slots.value(limit)
        )]
    );
    assert!(!fallback.skips(transfer));
    assert!(matches!(
        fallback.tail(latch).map(|tail| &tail.kind),
        Some(TailKind::Compare { .. })
    ));
    assert!(
        fallback
            .instructions(latch, &body.blocks[latch])
            .any(|(_, op)| { matches!(op, Selected::Immediate(imm) if imm.lhs == *old) })
    );
}

fn allocated_fusions(
    mir: &VerifiedMirProgram,
    body: &MirFunction,
    cancel: &CancellationToken,
) -> (Fusions, Slots, Vec<Edges>) {
    let mut module = mir
        .modules()
        .iter()
        .find(|m| &m.identity == mir.root())
        .unwrap()
        .clone()
        .into_unverified();
    module.functions[body.id.index()] = body.clone();
    let module = verify_mir(module, cancel).unwrap();
    let function = &module.functions[body.id.index()];
    let mut fusions = Fusions::select(function, cancel).unwrap();
    let ranges = intervals(
        function,
        module.analysis(body.id).unwrap(),
        &fusions,
        cancel,
    )
    .unwrap();
    let mut slots = Slots::new(function, Some(ranges), true, cancel).unwrap();
    let edges = slots.plan_edges(function, cancel).unwrap();
    fusions.finish_loops(&slots, &edges, cancel).unwrap();
    (fusions, slots, edges)
}

fn source_body<'a>(mir: &'a VerifiedMirProgram, name: &str) -> &'a MirFunction {
    mir.modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|body| body.instance.declaration.name() == Some(name))
        .unwrap()
}

fn induction_update(body: &MirFunction) -> MirValue {
    body.blocks
        .iter()
        .filter(|block| matches!(block.terminator, Some(Terminator::Branch { .. })))
        .find_map(|block| {
            block.instructions.iter().rev().find_map(|op| match op {
                Instruction::Binary {
                    dst,
                    op: BinaryOp::Add,
                    ..
                } => Some(*dst),
                _ => None,
            })
        })
        .expect("loop tail computes the induction update")
}

fn induction_update_uses(body: &MirFunction) -> usize {
    let sum = induction_update(body);
    let inputs = body
        .blocks
        .iter()
        .flat_map(|block| {
            block
                .instructions
                .iter()
                .flat_map(Instruction::inputs)
                .chain(block.terminator.as_ref().and_then(Terminator::input))
                .chain(block.edge_arguments.iter().flatten().copied())
        })
        .collect::<Vec<_>>();
    // Ignore only unused aliases left by local forwarding. An exit consuming
    // the update (directly or via an alias) still changes the use count.
    let unused_copies = body.blocks.iter().flat_map(|block| &block.instructions)
        .filter(|op| matches!(op, Instruction::Move { dst, src } if *src == sum && !inputs.contains(dst)))
        .count();
    inputs.iter().filter(|&&value| value == sum).count() - unused_copies
}

#[test]
fn loop_poll_origin_can_be_remapped_without_making_the_extension_jumpable() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(OptLevel::None, &cancel);
    let program = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let counted = function(&program, "counted_wide");
    let outside = function(&program, "less");
    let code = verified.instructions(counted).unwrap();
    let lp = instruction(code, Opcode::ForLoopI64);
    let extension = lp.for_loop_back_edge_origin_pc().unwrap();
    let corrupt_origin = |invalid| {
        let mut program = program.clone();
        program.functions[counted.index()]
            .debug
            .origins
            .iter_mut()
            .find(|entry| entry.pc as usize == extension)
            .unwrap()
            .origin = invalid;
        program
    };
    // Optional source positions describe final code, with no authored body anchor.
    for replacement in [Origin::Synthetic, origin(&verified, outside, 0).clone()] {
        let edited =
            VerifiedCompactProgram::new(corrupt_origin(replacement.clone()), &cancel).unwrap();
        assert_eq!(origin(&edited, counted, extension), &replacement);
    }

    let mut targeted = program;
    // Fallthrough may remove every forward Jump. Replace a single-word
    // instruction before the loop without changing any origin or boundary.
    let mut jump = *code
        .iter()
        .find(|op| op.start_pc < lp.start_pc && op.next_pc == op.start_pc + 1)
        .unwrap();
    jump.opcode = Opcode::Jump;
    replace(
        &mut targeted.functions[counted.index()],
        &jump,
        Operands::Jump {
            offset: extension as i64 - jump.start_pc as i64,
        },
    );
    assert_matches!(
        VerifiedCompactProgram::new(targeted, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "branch target is not an instruction start",
            ..
        }
    );
}

fn origin(program: &VerifiedCompactProgram, function: FunctionRef, pc: usize) -> &Origin {
    &program
        .function(function)
        .unwrap()
        .debug
        .origins
        .iter()
        .find(|entry| entry.pc as usize == pc)
        .unwrap()
        .origin
}

fn reject_forward_loop(
    mut product: CompactProgram,
    counted: FunctionRef,
    site: DecodedInstruction,
    cancel: &CancellationToken,
) {
    let Operands::ForLoop {
        index, limit, step, ..
    } = site.operands
    else {
        unreachable!()
    };
    replace(
        &mut product.functions[counted.index()],
        &site,
        Operands::ForLoop {
            index,
            limit,
            step,
            offset: (site.next_pc - site.start_pc) as i64,
        },
    );
    assert_matches!(
        VerifiedCompactProgram::new(product, cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "ForLoop requires a backward target",
            ..
        }
    );
}

fn function(program: &CompactProgram, name: &str) -> FunctionRef {
    let root = &program.modules[program.root.index()].identity;
    FunctionRef::new(
        program
            .functions
            .iter()
            .position(|f| {
                f.identity.declaration.module() == root
                    && f.identity.declaration.name() == Some(name)
            })
            .expect("root function"),
    )
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter()
        .find(|op| op.opcode == opcode)
        .expect("expected opcode")
}
