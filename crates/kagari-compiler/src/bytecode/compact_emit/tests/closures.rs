use super::source::{function_index, mir_with_level, replace};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactProgram, LocalKind, contract::BodyRole},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot, encode},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::assert_matches;
use std::slice;

const CLOSURES: &str = include_str!("../../../../tests/fixtures/compact-closures.kgr");

#[test]
fn closures_keep_captured_carriers_separate_from_user_arguments_and_named_values() {
    let cancel = CancellationToken::default();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    for level in [OptLevel::None, OptLevel::Release] {
        let mir = mir_with_level(CLOSURES, level);
        let compact = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&compact, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let program = verified.program();
        let maker = function_id(program, "make");
        let code = verified.instructions(maker).unwrap();
        let create = instruction(code, Opcode::MakeClosure);
        let Operands::MakeClosure {
            ref_base,
            scalar_base,
            target,
            ..
        } = create.operands
        else {
            unreachable!()
        };
        assert!(code.iter().any(|op| op.opcode == Opcode::MakeCellScalar));
        let maker = verified.function(maker).unwrap();
        assert_eq!(ref_base as usize, maker.refs.len());
        assert_eq!(scalar_base as usize, maker.scalars.len());
        let target = FunctionRef::new(target as usize);
        let body = verified.function(target).unwrap();
        let entry = verified.closure_entry(target).unwrap();
        assert_eq!(entry.capture_counts(), (1, 1));
        assert_eq!(entry.captures().len(), 2);
        assert!(entry.captures().contains(&SlotType::Cell(i32_ty.clone())));
        assert!(entry.captures().contains(&SlotType::Value(i32_ty.clone())));
        assert_eq!(body.signature.params, slice::from_ref(&i32_ty));
        assert_eq!(body.param_counts(), (0, 1));
        assert_eq!(body.refs[0], SlotType::Cell(i32_ty.clone()));
        assert_eq!(body.scalars[1], SlotType::Value(i32_ty.clone()));
        assert_eq!(body.role, BodyRole::Captured);
        if level == OptLevel::Release {
            assert!(body.debug.locals.is_empty());
        } else {
            for (name, kind, mutable) in [
                ("total", LocalKind::Capture, true),
                ("bias", LocalKind::Capture, false),
                ("n", LocalKind::Parameter, false),
            ] {
                let watch = body.debug.locals.iter().find(|w| w.name == name).unwrap();
                assert_eq!((watch.kind, watch.mutable, watch.depth), (kind, mutable, 0));
                assert_eq!(watch.pcs.start as usize, entry.entry_pc());
            }
        }
        let code = verified.instructions(target).unwrap();
        let first = code
            .iter()
            .find(|op| op.start_pc == entry.entry_pc())
            .unwrap();
        assert!(!matches!(
            first.opcode,
            Opcode::CaptureRef | Opcode::CaptureScalar
        ));
        assert_eq!(code[entry.captures().len() - 1].next_pc, first.start_pc);
        assert!(
            body.debug
                .origins
                .iter()
                .any(|origin| origin.pc as usize == first.start_pc)
        );
        assert!(code.iter().any(|op| op.opcode == Opcode::ReadCellScalar));
        assert!(code.iter().any(|op| op.opcode == Opcode::WriteCellScalar));

        let named = function_id(program, "named");
        let site = instruction(verified.instructions(named).unwrap(), Opcode::MakeClosure);
        let Operands::MakeClosure {
            ref_base: 0,
            scalar_base: 0,
            target,
            ..
        } = site.operands
        else {
            panic!("named creation has no captures")
        };
        let twice = function_id(program, "twice");
        assert_eq!(target as usize, twice.index());
        assert!(verified.closure_entry(twice).is_none());
        assert_eq!(program.functions[twice.index()].role, BodyRole::Ordinary);
        let ref_cell = function_id(program, "ref_cell");
        let code = verified.instructions(ref_cell).unwrap();
        instruction(code, Opcode::MakeCellRef);
        let Operands::MakeClosure { target, .. } = instruction(code, Opcode::MakeClosure).operands
        else {
            unreachable!()
        };
        let target = FunctionRef::new(target as usize);
        let body = verified.function(target).unwrap();
        assert_eq!(
            verified.closure_entry(target).unwrap().captures(),
            [SlotType::Cell(body.signature.result.clone())]
        );
        let code = verified.instructions(target).unwrap();
        instruction(code, Opcode::ReadCellRef);
        instruction(code, Opcode::WriteCellRef);

        let apply = function_id(program, "apply");
        let call = instruction(verified.instructions(apply).unwrap(), Opcode::CallClosure);
        let Operands::CallClosure {
            ref_base: 0,
            scalar_base,
            result: ResultSlot::Scalar(_),
            ..
        } = call.operands
        else {
            panic!("call stages only one scalar user argument")
        };
        assert_eq!(
            scalar_base as usize,
            verified.function(apply).unwrap().scalars.len()
        );
    }
}

#[test]
fn closure_watches_begin_at_executable_entry() {
    let cancel = CancellationToken::default();
    let mut program = emit(&mir_with_level(CLOSURES, OptLevel::None), &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let maker = function_id(&program, "make");
    let Operands::MakeClosure { target, .. } =
        instruction(verified.instructions(maker).unwrap(), Opcode::MakeClosure).operands
    else {
        unreachable!()
    };
    let target = FunctionRef::new(target as usize);
    let entry_pc = verified.closure_entry(target).unwrap().entry_pc() as u32;
    let body = &mut program.functions[target.index()];
    assert!(entry_pc > 0);
    let capture = body
        .debug
        .locals
        .iter_mut()
        .find(|local| local.name == "total")
        .expect("authored captured local");
    assert_eq!((capture.bank, capture.slot), (SlotBank::Ref, 0));
    assert_eq!(capture.pcs.start, entry_pc);
    capture.pcs.start = 0;
    let stripped = VerifiedCompactProgram::new(program, &cancel).unwrap();
    assert!(stripped.function(target).unwrap().debug.locals.is_empty());
    assert_eq!(
        stripped.closure_entry(target).unwrap().entry_pc() as u32,
        entry_pc
    );
}

#[test]
fn closure_retargeting_requires_the_capture_and_user_argument_abi() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(CLOSURES, OptLevel::None);
    let product = emit(&mir, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let maker = function_id(&product, "make");
    let other = function_id(&product, "other");
    let site = |id| instruction(verified.instructions(id).unwrap(), Opcode::MakeClosure);
    let Operands::MakeClosure {
        ref_base,
        scalar_base,
        dst,
        ..
    } = site(maker).operands
    else {
        unreachable!()
    };
    let Operands::MakeClosure {
        target: other_target,
        ..
    } = site(other).operands
    else {
        unreachable!()
    };
    let mut retargeted = product.clone();
    replace(
        &mut retargeted.functions[maker.index()],
        site(maker),
        Operands::MakeClosure {
            ref_base,
            scalar_base,
            dst,
            target: other_target,
        },
    );
    let edited = VerifiedCompactProgram::new(retargeted, &cancel).unwrap();
    let creation = instruction(edited.instructions(maker).unwrap(), Opcode::MakeClosure);
    assert!(
        matches!(creation.operands, Operands::MakeClosure{target,..} if target == other_target)
    );

    let apply = function_id(&product, "apply");
    let code = verified.instructions(apply).unwrap();
    let stage = instruction(code, Opcode::MoveToOutScalar);
    let Operands::Ab { a, .. } = stage.operands else {
        unreachable!()
    };
    let mut wrong_arg = product.clone();
    // The second incoming scalar parameter is an initialized bool, not i32.
    replace(
        &mut wrong_arg.functions[apply.index()],
        stage,
        Operands::Ab { a, b: 1 },
    );
    assert_matches!(
        VerifiedCompactProgram::new(wrong_arg, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped closure argument",
            ..
        }
    );

    let ref_cell = function_id(&product, "ref_cell");
    let stage = instruction(
        verified.instructions(ref_cell).unwrap(),
        Opcode::MoveToOutRef,
    );
    let Operands::Ab { a, .. } = stage.operands else {
        unreachable!()
    };
    let mut wrong_carrier = product.clone();
    // The first ref parameter is the same nominal payload but is not a Cell.
    replace(
        &mut wrong_carrier.functions[ref_cell.index()],
        stage,
        Operands::Ab { a, b: 0 },
    );
    assert_matches!(
        VerifiedCompactProgram::new(wrong_carrier, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "uninitialized or mistyped closure capture",
            ..
        }
    );

    let Operands::MakeClosure { target, .. } = site(ref_cell).operands else {
        unreachable!()
    };
    let code = verified
        .instructions(FunctionRef::new(target as usize))
        .unwrap();
    let last = instruction(code, Opcode::ReturnRef);
    let jump = encode(
        Opcode::JumpBack,
        Operands::Jump {
            offset: -(last.start_pc as i64),
        },
    )
    .unwrap();
    let mut enters_capture_prefix = product.clone();
    enters_capture_prefix.functions[target as usize].words[last.start_pc..last.next_pc]
        .copy_from_slice(jump.as_words());
    assert_matches!(
        VerifiedCompactProgram::new(enters_capture_prefix, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "branch target is not an instruction start",
            ..
        }
    );
}

fn function_id(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&program.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}
