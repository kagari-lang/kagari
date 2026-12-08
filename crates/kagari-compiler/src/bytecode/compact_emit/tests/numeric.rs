use super::source::mir;
use crate::bytecode::compact_emit::{EmitError, emit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    verify::{VerifiedCompactProgram, VerifyError},
    word::{
        Opcode, Operands, encode,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::ids::FunctionRef;
use kagari_types::scalar::BuiltinType;

#[test]
fn numeric_subop_is_bound_to_the_compiled_body_evidence() {
    let text = include_str!("../../../../tests/fixtures/compact-numeric.kgr");
    let mir = mir(text);
    let cancel = CancellationToken::default();
    let product = emit(&mir, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let divide = product
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("main"))
        .unwrap();
    let inst = verified
        .instructions(FunctionRef::new(divide))
        .unwrap()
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
    let mut changed = product;
    let words = encode(
        Opcode::NumericBinary,
        Operands::Numeric {
            dst,
            lhs,
            rhs,
            op: binary(NumericBinaryOp::Rem),
        },
    )
    .unwrap();
    changed.functions[divide].words[inst.start_pc..inst.next_pc].copy_from_slice(words.as_words());
    assert_eq!(
        VerifiedCompactProgram::new(changed, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence")
    );
    cancel.cancel();
    assert!(matches!(emit(&mir, &cancel), Err(EmitError::Cancelled)));
}
