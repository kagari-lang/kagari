use super::source::{function_index, mir, mir_with_level, replace};
use crate::{
    bytecode::compact_emit::{emit, emit_with_level},
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::{
    program::{CompactFunction, CompactProgram, Origin, SlotBank},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot, encode},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    ids::FunctionRef,
    native_import::foundation::FoundationNative,
    updates::{CallRequirement, CanonicalOperand, NativeWitness},
};
use kagari_mir::{
    instruction::{Instruction, Terminator},
    passes::OptLevel,
    program::{VerifiedMirProgram, updates, verify_program},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    language::binding::{result, result_declaration},
    scalar::BuiltinType,
    ty::Ty,
};
use std::sync::Arc;

const RESULT: &str = include_str!("../../../../tests/fixtures/compact-result.kgr");

#[test]
fn impossible_and_empty_entries_start_at_their_real_terminators() {
    let source = include_str!("../../../../tests/fixtures/compact-entry.kgr");
    let cancel = CancellationToken::default();
    let mut input = mir(source).into_unverified();
    let empty = input
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.functions)
        .find(|function| function.name == "empty")
        .unwrap();
    // Source lowering can materialize Unit; exercise a genuinely empty MIR block.
    let [block] = empty.blocks.as_mut_slice() else {
        panic!("empty function must have one block");
    };
    block.instructions.clear();
    block.instruction_spans.clear();
    block.instruction_scopes.clear();
    block.terminator = Some(Terminator::Return(None));
    empty.temps.clear();
    empty.semantic.registers.clear();
    input.update_evidence =
        updates::refresh(&input.modules, &input.update_evidence, &cancel).unwrap();
    let mir = verify_program(input, &cancel).unwrap();
    for level in [OptLevel::None, OptLevel::Release] {
        let program = emit_with_level(&mir, level, &cancel).unwrap();
        let id = function_id(&program, "impossible");
        let body = &program.functions[id.index()];
        let i32_ty = Ty::builtin(BuiltinType::I32);
        assert_eq!(
            body.signature.params,
            [
                Ty::builtin(BuiltinType::Never),
                i32_ty.clone(),
                Ty::array(Box::new(i32_ty))
            ]
        );
        assert_eq!(body.param_counts(), (1, 1));
        assert_eq!((body.refs.len(), body.scalars.len()), (1, 1));
        assert_eq!(body.debug.locals.len(), 2);
        for (name, bank) in [("other", SlotBank::Scalar), ("items", SlotBank::Ref)] {
            let watch = body
                .debug
                .locals
                .iter()
                .find(|local| local.name == name)
                .unwrap();
            assert_eq!((watch.bank, watch.slot, watch.pcs.clone()), (bank, 0, 0..1));
        }
        let verified = VerifiedCompactProgram::new(program, &cancel).unwrap();
        let project = function_id(verified.program(), "project");
        let code = verified.instructions(project).unwrap();
        let call = instruction(code, Opcode::CallDirect);
        let trap = instruction(code, Opcode::Trap);
        assert_eq!(call.next_pc, trap.start_pc);
        let origin = verified
            .function(project)
            .unwrap()
            .debug
            .origins
            .iter()
            .find(|origin| origin.pc as usize == trap.start_pc)
            .unwrap();
        let Origin::Source { span, .. } = &origin.origin else {
            panic!("projection must retain its source origin");
        };
        assert_eq!(
            &source[span.start as usize..span.end as usize],
            "observe(value, divisor).item"
        );
        let empty = function_id(verified.program(), "empty");
        for (id, opcode) in [(id, Opcode::Trap), (empty, Opcode::ReturnUnit)] {
            let body = verified.function(id).unwrap();
            let [instruction] = verified.instructions(id).unwrap() else {
                panic!("entry must contain only its real terminator");
            };
            assert_eq!(instruction.opcode, opcode);
            assert_eq!((instruction.start_pc, instruction.next_pc), (0, 1));
            let [origin] = body.debug.origins.as_slice() else {
                panic!("terminator must own the entry origin");
            };
            assert_eq!(origin.pc, 0);
            assert!(matches!(origin.origin, Origin::Source { .. }));
        }
        let body = verified.function(empty).unwrap();
        let value = body
            .debug
            .locals
            .iter()
            .find(|local| local.name == "value")
            .unwrap();
        assert_eq!(value.pcs, 0..1);
    }
}

#[test]
fn diverging_calls_preserve_slot_reuse_and_fusion_even_after_pruning() {
    let source = include_str!("../../../../tests/fixtures/compact-never.kgr");
    let cancel = CancellationToken::default();
    let admit = |input: &VerifiedMirProgram, level| {
        let product = emit_with_level(input, level, &cancel).unwrap();
        VerifiedCompactProgram::new(product, &cancel).unwrap()
    };
    let input = mir_with_level(source, OptLevel::None);
    let fresh = admit(&input, OptLevel::None);
    let reused = admit(&input, OptLevel::Debug);
    let optimized = admit(&mir(source), OptLevel::Release);
    for (name, survives) in [("cold", true), ("short_circuit", false)] {
        let id = function_id(fresh.program(), name);
        let code = fresh.instructions(id).unwrap();
        let call = instruction(code, Opcode::CallDirect);
        assert!(matches!(
            call.operands,
            Operands::CallDirect {
                result: ResultSlot::Unit,
                ..
            }
        ));
        assert!(
            code.iter()
                .any(|op| op.start_pc == call.next_pc && op.opcode == Opcode::Trap)
        );
        assert!(
            reused.function(id).unwrap().scalars.len() < fresh.function(id).unwrap().scalars.len()
        );

        let id = function_id(optimized.program(), name);
        let code = optimized.instructions(id).unwrap();
        assert_eq!(
            code.iter().any(|op| op.opcode == Opcode::CallDirect),
            survives
        );
        assert!(matches!(
            instruction(code, Opcode::RemI32Imm).operands,
            Operands::AluImm { imm: 97, .. }
        ));
    }
}

fn authored_mir(cancel: &CancellationToken) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-result.kgr", RESULT));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    // Compile the authored Result protocol with the imports of core::ops, including
    // core::option's Default dependency. Other providers require Native evidence.
    let modules = [
        "result", "convert", "ops", "cmp", "iter", "option", "default",
    ];
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                let dependency = module.package().as_str() == "kagari-core"
                    && module
                        .segment(0)
                        .is_some_and(|name| modules.contains(&name));
                (file.id() == root || dependency).then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_exact_provider_evidence(&checked, [], cancel).unwrap();
    let mut options = MirLoweringOptions::default();
    options.optimization.level = OptLevel::None;
    lower_program_with_demands(&input, &options, None).unwrap()
}

#[test]
fn authored_result_protocol_roundtrips_compact() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(&cancel);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let never = Ty::builtin(BuiltinType::Never);
    let residual = result(never.clone(), i32_ty.clone());
    let forward = mir
        .modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|body| body.instance.declaration.name() == Some("from_residual"))
        .unwrap();
    assert_eq!(forward.semantic.params[&0], residual);
    // Result<!, i32> is inhabited. The Ok edge ends at its own trap before
    // projecting the impossible value, even without any optimization.
    let ok = forward
        .blocks
        .iter()
        .find_map(|block| {
            let Instruction::TestEnumVariant {
                dst,
                enumeration,
                variant: 0,
                ..
            } = block.instructions.last()?
            else {
                return None;
            };
            let Terminator::Branch {
                cond, then_block, ..
            } = block.terminator.as_ref()?
            else {
                return None;
            };
            (cond == dst
                && enumeration.declaration == result_declaration()
                && enumeration.arguments == [never.clone(), i32_ty.clone()])
            .then(|| &forward.blocks[then_block.index()])
        })
        .expect("Ok branch of the concrete residual");
    assert!(ok.instructions.is_empty());
    assert!(matches!(ok.terminator, Some(Terminator::Unreachable)));
    assert!(forward.blocks.iter().flat_map(|block| &block.instructions).any(|op| {
        matches!(op, Instruction::ReadEnumPayload { dst, enumeration, variant: 1, .. }
            if enumeration.declaration == result_declaration() && forward.semantic.registers[&dst.temp.index()] == i32_ty)
    }));
    let regular = result(i32_ty.clone(), i32_ty.clone());
    for level in [OptLevel::None, OptLevel::Release] {
        let emitted = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&emitted, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let program = verified.program();
        let propagate = function_id(program, "propagate");
        let calls = verified
            .instructions(propagate)
            .unwrap()
            .iter()
            .filter_map(|op| match op.operands {
                Operands::CallDirect { target, .. } => Some(FunctionRef::new(target as usize)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [origin, branch, from_residual] = calls[..] else {
            panic!("expected origin, branch, and residual calls")
        };
        assert_eq!(origin, function_id(program, "origin"));
        let construct = instruction(
            verified.instructions(origin).unwrap(),
            Opcode::MakeResultErr,
        );
        let Operands::Construct {
            layout,
            variant: Some(1),
            ..
        } = construct.operands
        else {
            panic!("not the reporting variant")
        };
        let layout = verified.enum_layout(origin, layout).unwrap();
        assert_eq!(layout.declaration, result_declaration());
        assert!(layout.variants[1].reports_failure);
        for (body_id, name, opcode, capability, arguments, result) in [
            (
                branch,
                "branch",
                Opcode::MakeErrResidual,
                FoundationNative::MakeErrResidual,
                [regular.clone(), i32_ty.clone()],
                &residual,
            ),
            (
                from_residual,
                "from_residual",
                Opcode::ForwardErrOrigin,
                FoundationNative::ForwardErrOrigin,
                [residual.clone(), i32_ty.clone()],
                &regular,
            ),
        ] {
            let body = verified.function(body_id).unwrap();
            let application = &body.identity;
            assert_eq!(
                application.declaration.module(),
                result_declaration().module()
            );
            assert_eq!(application.declaration.kind(), Some(DefinitionKind::Method));
            assert_eq!(application.declaration.name(), Some(name));
            assert_eq!(
                application.arguments,
                vec![i32_ty.clone(); if name == "branch" { 2 } else { 3 }]
            );
            assert!(
                program
                    .update_evidence
                    .targets
                    .iter()
                    .any(|target| target.function == body_id && &target.application == application)
            );
            let code = verified.instructions(body_id).unwrap();
            let transfer = instruction(code, opcode);
            let Operands::ResultOrigin { import, .. } = transfer.operands else {
                unreachable!()
            };
            let native = verified.native_import(body_id, import).unwrap();
            assert_eq!(FoundationNative::for_id(&native.binding), Some(capability));
            assert_eq!(native.signature.params, arguments);
            assert_eq!(&native.signature.result, result);
            assert!(matches!(
                transfer.operands,
                Operands::ResultOrigin {
                    bank: SlotBank::Scalar,
                    ..
                }
            ));
            assert!(!code.iter().any(|op| op.opcode == Opcode::MakeResultErr));
            let evidence = program
                .update_evidence
                .bodies
                .iter()
                .find(|record| &record.requirement.origin == application)
                .unwrap();
            assert!(
                evidence
                    .requirement
                    .calls
                    .contains(&CallRequirement::Native(Box::new(NativeWitness::new(
                        application.module(),
                        native.clone()
                    ))))
            );
            let site = evidence
                .actual_instructions
                .iter()
                .find(|site| site.opcode == opcode as u32)
                .unwrap();
            assert_eq!(
                site.operands[3..],
                [
                    CanonicalOperand::Application(native.instance.clone()),
                    CanonicalOperand::Declaration(native.binding.clone())
                ]
            );
        }
        let code = verified.instructions(from_residual).unwrap();
        assert!(
            instruction(code, Opcode::TestEnumVariant).start_pc
                < instruction(code, Opcode::Trap).start_pc
        );
        assert!(
            !verified
                .function(from_residual)
                .unwrap()
                .scalars
                .iter()
                .any(|slot| slot.semantic_type().is_never())
        );
    }
}

#[test]
fn result_authority_and_origin_evidence_are_independently_verified() {
    let cancel = CancellationToken::default();
    let program = emit(&authored_mir(&cancel), &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let branch = function_id(&program, "branch");
    let forward = function_id(&program, "from_residual");
    let code = verified.instructions(branch).unwrap();
    let transfer = instruction(code, Opcode::MakeErrResidual);
    let Operands::ResultOrigin {
        dst,
        original,
        payload,
        bank,
        import,
    } = transfer.operands
    else {
        unreachable!()
    };
    let forward_transfer = instruction(
        verified.instructions(forward).unwrap(),
        Opcode::ForwardErrOrigin,
    );
    let Operands::ResultOrigin {
        import: other,
        dst: forward_dst,
        original: forward_original,
        payload: forward_payload,
        bank: forward_bank,
    } = forward_transfer.operands
    else {
        unreachable!()
    };
    let owner = program
        .modules
        .iter()
        .position(|module| &module.identity == result_declaration().module())
        .unwrap();
    let native = verified.native_import(branch, import).unwrap();

    let mut reordered = program.clone();
    reordered.modules[owner]
        .native_imports
        .swap(import as usize, other as usize);
    replace(
        &mut reordered.functions[branch.index()],
        transfer,
        Operands::ResultOrigin {
            dst,
            original,
            payload,
            bank,
            import: other,
        },
    );
    replace(
        &mut reordered.functions[forward.index()],
        forward_transfer,
        Operands::ResultOrigin {
            dst: forward_dst,
            original: forward_original,
            payload: forward_payload,
            bank: forward_bank,
            import,
        },
    );
    VerifiedCompactProgram::new(reordered, &cancel)
        .expect("local import index is not executable identity");

    let reject = |program, message| {
        assert_eq!(
            VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
            VerifyError::InvalidProduct(message)
        )
    };
    let mut wrong_import = program.clone();
    replace(
        &mut wrong_import.functions[branch.index()],
        transfer,
        Operands::ResultOrigin {
            dst,
            original,
            payload,
            bank,
            import: other,
        },
    );
    reject(wrong_import, "Result origin native import");

    let mut wrong_operand = program.clone();
    replace(
        &mut wrong_operand.functions[branch.index()],
        transfer,
        Operands::ResultOrigin {
            dst,
            original: dst,
            payload,
            bank,
            import,
        },
    );
    reject(wrong_operand, "local operand exact type");

    let mut wrong_payload = program.clone();
    replace(
        &mut wrong_payload.functions[branch.index()],
        transfer,
        Operands::ResultOrigin {
            dst,
            original,
            payload: original,
            bank: SlotBank::Ref,
            import,
        },
    );
    reject(wrong_payload, "local operand exact type");

    let mut foreign = program.clone();
    foreign.modules[foreign.root.index()]
        .native_imports
        .push(native.clone());
    reject(foreign, "reserved Foundation import ownership");

    let mut bypass = program;
    let origin = function_id(&bypass, "origin");
    let reporting = instruction(
        verified.instructions(origin).unwrap(),
        Opcode::MakeResultErr,
    );
    patch_opcode(
        &mut bypass.functions[origin.index()],
        reporting,
        Opcode::MakeEnum,
    );
    reject(
        bypass,
        "Result Err constructor requires canonical reporting variant and explicit origin capture",
    );
}

fn function_id(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&program.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}

fn patch_opcode(body: &mut CompactFunction, op: &DecodedInstruction, opcode: Opcode) {
    let encoded = encode(opcode, op.operands).unwrap();
    body.words[op.start_pc..op.next_pc].copy_from_slice(encoded.as_words());
}
