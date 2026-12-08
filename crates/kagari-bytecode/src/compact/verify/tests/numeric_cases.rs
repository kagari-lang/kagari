use super::{
    BuiltinType, CompactOp, Opcode, Operands, VerifyError, check, encode, fixture, with_origin,
};
use crate::compact::word::numeric::{NumericBinaryOp, NumericOp};
use kagari_exec::numeric_exec::NumericConversion;

#[test]
fn numeric_escape_verifies_exact_types_and_shift_reads_before_publishing_result() {
    use BuiltinType::{F32, I8, U8, U16};
    let mut product = fixture(&[I8, U16, U8], &[I8, U16], I8);
    let body = &mut product.functions[0];
    with_origin(body, Opcode::Poll, Operands::None);
    let shift = |rhs, ty| Operands::Numeric {
        dst: 3,
        lhs: 0,
        rhs: Some(rhs),
        op: NumericOp::Binary {
            op: NumericBinaryOp::Shr,
            input: I8,
            rhs: ty,
        },
    };
    let pc = with_origin(body, Opcode::NumericBinary, shift(1, U16)) as usize;
    with_origin(body, Opcode::ReturnScalar, Operands::A { a: 3 });
    assert!(check(&product).is_ok());

    for (operands, reason) in [
        (shift(2, U16), "local operand exact type"),
        (shift(1, F32), "numeric operation contract"),
        (shift(4, U16), "read of uninitialized local"),
    ] {
        let mut changed = product.clone();
        changed.functions[0].words[pc..pc + 2]
            .copy_from_slice(encode(Opcode::NumericBinary, operands).unwrap().as_words());
        assert_eq!(check(&changed), Err(VerifyError::InvalidProduct(reason)));
    }
    let mut malformed = product.clone();
    malformed.functions[0].words[pc + 1] = CompactOp::from_le_bytes([0xff, 1, 6, 0]);
    assert_eq!(
        check(&malformed),
        Err(VerifyError::InvalidProduct(
            "invalid instruction word encoding"
        ))
    );
    product.functions[0].debug.origins.remove(1);
    assert_eq!(
        check(&product),
        Err(VerifyError::InvalidProduct(
            "missing required instruction origin"
        ))
    );
}

#[test]
fn numeric_conversion_rejects_invalid_domains_and_exact_destination_mismatch() {
    use BuiltinType::{Bool, I8, I16};
    let mut product = fixture(&[I16], &[I8], I8);
    let body = &mut product.functions[0];
    with_origin(body, Opcode::Poll, Operands::None);
    let cast = |target| Operands::Numeric {
        dst: 1,
        lhs: 0,
        rhs: None,
        op: NumericOp::Convert(NumericConversion {
            source: I16,
            target,
        }),
    };
    let pc = with_origin(body, Opcode::NumericConvert, cast(I8)) as usize;
    with_origin(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    assert!(check(&product).is_ok());
    for (target, reason) in [
        (Bool, "numeric operation contract"),
        (I16, "local operand exact type"),
    ] {
        product.functions[0].words[pc..pc + 2].copy_from_slice(
            encode(Opcode::NumericConvert, cast(target))
                .unwrap()
                .as_words(),
        );
        assert_eq!(check(&product), Err(VerifyError::InvalidProduct(reason)));
    }
}
