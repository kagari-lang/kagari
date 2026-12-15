use super::ScalarBinaryOp;
use crate::numeric_exec::payload::operation::ScalarOperation;
use kagari_types::{
    arithmetic::{
        ArithmeticError,
        OverflowPolicy::{Checked, Wrapping},
    },
    integer::{self, IntegerOp},
    numeric::{self, Number},
    scalar::{BuiltinType, error::ScalarError},
};

const INTEGERS: [BuiltinType; 8] = [
    BuiltinType::I8,
    BuiltinType::I16,
    BuiltinType::I32,
    BuiltinType::I64,
    BuiltinType::U8,
    BuiltinType::U16,
    BuiltinType::U32,
    BuiltinType::U64,
];

#[test]
fn character_operations_preserve_scalar_domain_without_numeric_operations() {
    for (op, expected) in [
        (ScalarBinaryOp::Eq, 0),
        (ScalarBinaryOp::NotEq, 1),
        (ScalarBinaryOp::Lt, 1),
        (ScalarBinaryOp::Le, 1),
        (ScalarBinaryOp::Gt, 0),
        (ScalarBinaryOp::Ge, 0),
    ] {
        let operation = ScalarOperation::binary(op, BuiltinType::Char).unwrap();
        assert_eq!(operation.evaluate(0xd7ff, 0xe000, Checked), Ok(expected));
        for invalid in [0xd800, 0xdfff, 0x110000, 0x1_0000_0061, u64::MAX] {
            assert_eq!(
                operation.evaluate(invalid, 0, Checked),
                Err(ScalarError::InvalidUnicodeScalar)
            );
            assert_eq!(
                operation.evaluate(0, invalid, Checked),
                Err(ScalarError::InvalidUnicodeScalar)
            );
        }
    }
    for op in [
        ScalarBinaryOp::Add,
        ScalarBinaryOp::Sub,
        ScalarBinaryOp::Mul,
        ScalarBinaryOp::Div,
        ScalarBinaryOp::Rem,
    ] {
        assert!(ScalarOperation::binary(op, BuiltinType::Char).is_none());
    }
    assert!(ScalarOperation::conversion(BuiltinType::Char, BuiltinType::U32).is_none());
    assert!(ScalarOperation::conversion(BuiltinType::U32, BuiltinType::Char).is_none());
    assert!(ScalarOperation::integer(IntegerOp::BitNot, BuiltinType::Char, None).is_none());
}

#[test]
fn prepared_integer_operations_keep_domains_and_failures() {
    let ops = [
        IntegerOp::Add,
        IntegerOp::Sub,
        IntegerOp::Mul,
        IntegerOp::Div,
        IntegerOp::Rem,
        IntegerOp::BitAnd,
        IntegerOp::BitOr,
        IntegerOp::BitXor,
        IntegerOp::BitNot,
    ];
    for ty in INTEGERS {
        let (bits, signed) = ty.integer_layout().unwrap();
        let (min, max) = ty.integer_bounds().unwrap();
        // Independent reasons catch erasure or misclassification in shared routing.
        for (op, lhs, rhs, reason) in [
            (IntegerOp::Add, max, 1, ArithmeticError::Overflow.into()),
            (IntegerOp::Div, 1, 0, ArithmeticError::DivisionByZero.into()),
            (
                IntegerOp::Rem,
                1,
                0,
                ArithmeticError::RemainderByZero.into(),
            ),
        ] {
            assert_eq!(
                ScalarOperation::integer(op, ty, Some(ty))
                    .unwrap()
                    .evaluate(lhs as u64, rhs as u64, Checked),
                Err(reason),
                "{ty:?}/{op:?}"
            );
        }
        for (op, lhs, rhs, result) in [
            (IntegerOp::Add, max, 1, min),
            (IntegerOp::Sub, min, 1, max),
            (IntegerOp::Mul, max, 2, if signed { -2 } else { max - 1 }),
        ] {
            let operation = ScalarOperation::integer(op, ty, Some(ty)).unwrap();
            assert_eq!(
                operation.evaluate(lhs as u64, rhs, Wrapping),
                Ok(result as u64),
                "{ty:?}/{op:?}"
            );
        }
        for op in ops {
            let operation = ScalarOperation::integer(
                op,
                ty,
                if op == IntegerOp::BitNot {
                    None
                } else {
                    Some(ty)
                },
            )
            .unwrap();
            for lhs in [min, min + 1, 0, 1, max] {
                for rhs in [min, 0, 1, max] {
                    let expected =
                        integer::integer_operation(op, lhs, rhs, bits, signed).map(|v| v as u64);
                    assert_eq!(
                        operation.evaluate(lhs as u64, rhs as u64, Checked),
                        expected,
                        "{ty:?}/{op:?}/{lhs}/{rhs}"
                    );
                    if matches!(op, IntegerOp::Div | IntegerOp::Rem) {
                        assert_eq!(
                            operation.evaluate(lhs as u64, rhs as u64, Wrapping),
                            expected,
                            "{ty:?}/{op:?}/{lhs}/{rhs}"
                        );
                    }
                }
            }
        }
        for rhs_ty in INTEGERS {
            let (_, rhs_max) = rhs_ty.integer_bounds().unwrap();
            for op in [IntegerOp::Shl, IntegerOp::Shr] {
                let operation = ScalarOperation::integer(op, ty, Some(rhs_ty)).unwrap();
                for rhs in [
                    0,
                    1,
                    i128::from(bits - 1),
                    i128::from(bits),
                    i128::from(bits + 1),
                    rhs_max,
                ] {
                    let expected =
                        integer::integer_operation(op, max, rhs, bits, signed).map(|v| v as u64);
                    assert_eq!(
                        operation.evaluate(max as u64, rhs as u64, Checked),
                        expected,
                        "{ty:?}/{rhs_ty:?}/{op:?}/{rhs}"
                    );
                }
            }
        }
    }
    let invalid = Err(ScalarError::InvalidOperandDomain);
    assert_eq!(
        ScalarOperation::integer(IntegerOp::Add, BuiltinType::I8, Some(BuiltinType::I8))
            .unwrap()
            .evaluate(128, 0, Wrapping),
        invalid
    );
    assert_eq!(
        ScalarOperation::integer(IntegerOp::Shr, BuiltinType::I32, Some(BuiltinType::U8))
            .unwrap()
            .evaluate(1, u64::MAX, Checked),
        invalid
    );
    assert_eq!(
        ScalarOperation::conversion(BuiltinType::I8, BuiltinType::I8)
            .unwrap()
            .evaluate(128, 0, Checked),
        invalid
    );
    // The high bit of an unsigned count does not indicate a negative shift.
    let shift =
        ScalarOperation::integer(IntegerOp::Shr, BuiltinType::I16, Some(BuiltinType::U64)).unwrap();
    assert_eq!(
        shift.evaluate((-7_i16) as u64, 1, Checked),
        Ok((-4_i16) as u64)
    );
    assert_eq!(shift.evaluate(1, 1 << 63, Checked), Ok(1));
    let signed =
        ScalarOperation::integer(IntegerOp::Shl, BuiltinType::U8, Some(BuiltinType::I64)).unwrap();
    assert_eq!(
        signed.evaluate(1, 1 << 63, Wrapping),
        Err(ScalarError::ShiftOutOfRange)
    );
    assert_eq!(shift.evaluate(0xffff, 1 << 32, Checked), invalid);
    // Invalid operands are rejected before an otherwise applicable division trap.
    assert_eq!(
        ScalarOperation::integer(IntegerOp::Div, BuiltinType::I8, Some(BuiltinType::I8))
            .unwrap()
            .evaluate(128, 0, Checked),
        invalid
    );
    assert_eq!(
        ScalarOperation::integer(IntegerOp::Add, BuiltinType::I8, Some(BuiltinType::I8))
            .unwrap()
            .evaluate(127, 1, Checked),
        Err(ArithmeticError::Overflow.into())
    );
}

#[test]
fn prepared_casts_preserve_full_payload_and_float_edges() {
    let mut types = INTEGERS.to_vec();
    types.extend([BuiltinType::F32, BuiltinType::F64]);
    for &source in &types {
        let values = match source {
            BuiltinType::F32 => [f32::NAN, f32::NEG_INFINITY, f32::INFINITY, -0.0, 255.9]
                .map(Number::F32)
                .to_vec(),
            BuiltinType::F64 => [f64::NAN, f64::NEG_INFINITY, f64::INFINITY, -0.0, 255.9]
                .map(Number::F64)
                .to_vec(),
            _ => {
                let (min, max) = source.integer_bounds().unwrap();
                [min, 0, 1, max].map(Number::Integer).to_vec()
            }
        };
        for &target in &types {
            let operation = ScalarOperation::conversion(source, target).unwrap();
            for &value in &values {
                assert_eq!(
                    operation.evaluate(bits(value), 0, Checked).unwrap(),
                    bits(numeric::cast(value, target.number_type().unwrap())),
                    "{source:?}/{target:?}/{value:?}"
                );
            }
        }
    }
    // One above a midpoint at a magnitude where f64 would lose the low bit.
    let midpoint = (1_u64 << 63) + (1_u64 << 39);
    let round = ScalarOperation::conversion(BuiltinType::U64, BuiltinType::F32).unwrap();
    assert_eq!(round.evaluate(midpoint + 1, 0, Checked), Ok(0x5f00_0001));
    for payload in [0x8000_0000_0000_0000, 0x7ff0_0000_0000_0001, u64::MAX] {
        assert_eq!(
            ScalarOperation::conversion(BuiltinType::F64, BuiltinType::F64)
                .unwrap()
                .evaluate(payload, 0, Checked)
                .unwrap(),
            payload
        );
    }
    assert_eq!(
        ScalarOperation::conversion(BuiltinType::Bool, BuiltinType::U64)
            .unwrap()
            .evaluate(1, 0, Checked),
        Ok(1)
    );
}

fn bits(value: Number) -> u64 {
    match value {
        Number::Integer(v) => v as u64,
        Number::F32(v) => u64::from(v.to_bits()),
        Number::F64(v) => v.to_bits(),
    }
}
