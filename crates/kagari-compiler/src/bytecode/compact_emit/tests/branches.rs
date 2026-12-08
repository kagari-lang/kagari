use super::source::{function_index, replace};
use crate::{
    bytecode::compact_emit::{
        emit_with_level,
        fusion::{Fusions, TailKind},
    },
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    compact::{
        program::{CompactProgram, Origin},
        verify::{VerifiedCompactProgram, VerifyError},
        wire,
        word::{DecodedInstruction, Opcode, Operands},
    },
    instruction::ConstantOperand,
};
use kagari_core_source::include_foundation;
use kagari_exec::ids::FunctionRef;
use kagari_mir::{
    function::MirFunction,
    instruction::{Instruction, MirValue, Terminator},
    passes::OptLevel,
    program::VerifiedMirProgram,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::sync::Arc;

const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-branches.kgr");

fn authored_mir(level: OptLevel, cancel: &CancellationToken) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-branches.kgr", SOURCE));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    // `<` uses the authored comparison declarations even for primitive inputs.
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some("cmp" | "option" | "default" | "ops")
                        ))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_exact_provider_evidence(&checked, [], cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = level;
    lower_program_with_demands(&input, &options, None).unwrap()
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
    assert_eq!(
        VerifiedCompactProgram::new(product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("backward transfer requires JumpBack")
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
            let body = source_body(&mir, "counted");
            assert_eq!(induction_update_uses(body), 2);
            let mut extra_use = body.clone();
            let sum = induction_update(&extra_use);
            let exit = extra_use
                .blocks
                .iter_mut()
                .find(|block| matches!(block.terminator, Some(Terminator::Return(Some(_)))))
                .unwrap();
            exit.terminator = Some(Terminator::Return(Some(sum)));
            assert_eq!(induction_update_uses(&extra_use), 3);
            let fusions = Fusions::select(&extra_use, &cancel).unwrap();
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
                Instruction::StoreLocal { src, .. } => Some(*src),
                _ => None,
            })
        })
        .expect("loop tail stores the induction update")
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
fn loop_poll_origin_is_owned_and_does_not_make_the_extension_jumpable() {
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
    for (invalid, diagnostic) in [
        (
            Origin::Synthetic,
            "synthetic origin for authored instruction",
        ),
        (
            origin(&verified, outside, 0).clone(),
            "origin outside authored body anchor",
        ),
    ] {
        assert_eq!(
            VerifiedCompactProgram::new(corrupt_origin(invalid), &cancel).unwrap_err(),
            VerifyError::InvalidProduct(diagnostic)
        );
    }

    let mut targeted = program;
    let jump = instruction(code, Opcode::Jump);
    replace(
        &mut targeted.functions[counted.index()],
        jump,
        Operands::Jump {
            offset: extension as i64 - jump.start_pc as i64,
        },
    );
    assert_eq!(
        VerifiedCompactProgram::new(targeted, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("branch target is not an instruction start")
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
    assert_eq!(
        VerifiedCompactProgram::new(product, cancel).unwrap_err(),
        VerifyError::InvalidProduct("ForLoop requires a backward target")
    );
}

fn function(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&program.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter()
        .find(|op| op.opcode == opcode)
        .expect("expected opcode")
}
