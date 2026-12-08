use super::source::{function_index, mir, replace};
use crate::{
    bytecode::compact_emit::{emit, emit_with_level},
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::compact::{
    program::{CompactFunction, CompactProgram},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, encode},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    ids::FunctionRef,
    native_import::foundation::FoundationNative,
    updates::{CallRequirement, CanonicalOperand, NativeWitness},
};
use kagari_mir::{instruction::Instruction, passes::OptLevel, program::VerifiedMirProgram};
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
fn impossible_formal_is_retained_in_the_signature_without_a_runtime_slot() {
    let source = "pub fn impossible(value: !, other: i32) -> i32 { value }";
    let cancel = CancellationToken::default();
    let program = emit(&mir(source), &cancel).unwrap();
    let id = function_id(&program, "impossible");
    let body = &program.functions[id.index()];
    assert_eq!(
        body.signature.params,
        [BuiltinType::Never, BuiltinType::I32].map(Ty::builtin)
    );
    assert_eq!(body.param_counts(), (0, 1));
    let verified = VerifiedCompactProgram::new(program, &cancel).unwrap();
    assert!(matches!(verified.instructions(id).unwrap(), [poll, trap]
        if poll.opcode == Opcode::Poll && trap.opcode == Opcode::Trap));
}

fn authored_mir(cancel: &CancellationToken) -> VerifiedMirProgram {
    let file = Arc::new(SourceFile::new("compact-result.kgr", RESULT));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    // Keep the authored protocol and helpers; unrelated foundation modules
    // require executable bridge instances outside the compact subset.
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(module.segment(0), Some("result" | "ops" | "convert")))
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
    options.optimization.level = OptLevel::None;
    lower_program_with_demands(&input, &options, None).unwrap()
}

#[test]
fn authored_result_protocol_roundtrips_compact() {
    let cancel = CancellationToken::default();
    let mir = authored_mir(&cancel);
    let impossible = mir
        .modules()
        .iter()
        .flat_map(|module| &module.functions)
        .find(|body| body.instance.declaration.name() == Some("from_residual"))
        .unwrap();
    assert!(impossible.blocks.iter().flat_map(|block| &block.instructions).any(|op| {
        matches!(op, Instruction::ReadEnumPayload {dst, enumeration, variant: 0, ..}
            if enumeration.declaration == result_declaration() && impossible.semantic.registers[&dst.temp.index()].is_never())
    }));
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let residual = result(Ty::builtin(BuiltinType::Never), i32_ty.clone());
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
        for (body_id, name, opcode, capability, arguments, result) in [
            (
                branch,
                "branch",
                Opcode::MakeErrResidual,
                FoundationNative::MakeErrResidual,
                [regular.clone(), residual.clone()],
                &residual,
            ),
            (
                from_residual,
                "from_residual",
                Opcode::ForwardErrOrigin,
                FoundationNative::ForwardErrOrigin,
                [residual.clone(), regular.clone()],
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
            let construct = instruction(code, Opcode::MakeResultErr);
            let Operands::Construct {
                layout,
                variant: Some(1),
                ..
            } = construct.operands
            else {
                panic!("not the reporting variant")
            };
            assert!(construct.start_pc < transfer.start_pc);
            let layout = verified.enum_layout(body_id, layout).unwrap();
            assert_eq!(layout.declaration, result_declaration());
            assert!(layout.variants[1].reports_failure);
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
        replacement,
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
        replacement: forward_replacement,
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
            replacement,
            import: other,
        },
    );
    replace(
        &mut reordered.functions[forward.index()],
        forward_transfer,
        Operands::ResultOrigin {
            dst: forward_dst,
            original: forward_original,
            replacement: forward_replacement,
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
            replacement,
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
            original: replacement,
            replacement,
            import,
        },
    );
    reject(wrong_operand, "local operand exact type");

    let mut foreign = program.clone();
    foreign.modules[foreign.root.index()]
        .native_imports
        .push(native.clone());
    reject(foreign, "reserved Foundation import ownership");

    let mut bypass = program;
    let reporting = instruction(code, Opcode::MakeResultErr);
    patch_opcode(
        &mut bypass.functions[branch.index()],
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
