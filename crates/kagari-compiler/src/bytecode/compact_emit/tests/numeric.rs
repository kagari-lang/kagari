use super::source::{function_index, mir, replace};
use crate::bytecode::compact_emit::{EmitError, emit, emit_with_level};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    verify::VerifiedCompactProgram,
    word::{
        DecodedInstruction, Opcode, Operands,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::OptLevel;
use kagari_types::scalar::BuiltinType;

#[test]
fn numeric_subop_and_signed_immediate_follow_the_final_words() {
    let text = include_str!("../../../../tests/fixtures/compact-numeric.kgr");
    let mir = mir(text);
    let cancel = CancellationToken::default();
    let product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let divide = function_index(&product.functions, "main");
    let instructions = verified.instructions(FunctionRef::new(divide)).unwrap();
    let inst = instructions
        .iter()
        .find(|inst| inst.opcode == Opcode::NumericBinary)
        .unwrap();
    let Operands::Numeric { dst, lhs, rhs, op } = inst.operands else {
        panic!("missing division descriptor")
    };
    let binary = |op| NumericOp::Binary {
        op,
        input: BuiltinType::I32,
        rhs: BuiltinType::I32,
    };
    assert_eq!(op, binary(NumericBinaryOp::Div));
    let verify_change = |site: &DecodedInstruction, operands| {
        let mut changed = product.clone();
        replace(&mut changed.functions[divide], site, operands);
        let verified = VerifiedCompactProgram::new(changed, &cancel).unwrap();
        let edited = verified
            .instructions(FunctionRef::new(divide))
            .unwrap()
            .iter()
            .find(|op| op.start_pc == site.start_pc)
            .unwrap();
        assert_eq!(edited.operands, operands);
        assert_ne!(edited.operands, site.operands);
    };
    verify_change(
        inst,
        Operands::Numeric {
            dst,
            lhs,
            rhs,
            op: binary(NumericBinaryOp::Rem),
        },
    );
    let immediate = instructions
        .iter()
        .find(|inst| inst.opcode == Opcode::NumericBinaryImm)
        .unwrap();
    let Operands::NumericImm { dst, lhs, imm, op } = immediate.operands else {
        panic!("missing immediate descriptor")
    };
    assert_eq!((op, imm), (binary(NumericBinaryOp::Div), -3));
    verify_change(
        immediate,
        Operands::NumericImm {
            dst,
            lhs,
            imm: 3,
            op,
        },
    );
    cancel.cancel();
    assert!(matches!(emit(&mir, &cancel), Err(EmitError::Cancelled)));
}
