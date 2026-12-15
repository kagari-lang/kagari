use super::*;
use kagari_types::arithmetic::ArithmeticError;
use kagari_types::scalar::error::ScalarError;

#[test]
fn character_constants_compare_without_arithmetic_or_integer_coercion() {
    for (op, expected) in [
        (BinaryOp::Eq, false),
        (BinaryOp::NotEq, true),
        (BinaryOp::Lt, true),
        (BinaryOp::Le, true),
        (BinaryOp::Gt, false),
        (BinaryOp::Ge, false),
    ] {
        assert_eq!(
            binary(op, ScalarValue::Char('\0'), ScalarValue::Char('\u{10ffff}')),
            Some(Ok(ScalarValue::Bool(expected)))
        );
    }
    for op in [
        BinaryOp::Add,
        BinaryOp::Sub,
        BinaryOp::Mul,
        BinaryOp::Div,
        BinaryOp::Rem,
        BinaryOp::BitAnd,
        BinaryOp::Shl,
    ] {
        assert_eq!(
            binary(op, ScalarValue::Char('a'), ScalarValue::Char('b')),
            None
        );
    }
    assert_eq!(
        binary(
            BinaryOp::Eq,
            ScalarValue::Char('a'),
            ScalarValue::integer(97, IntegerType::U32).unwrap()
        ),
        None
    );
}

#[test]
fn checked_constants_share_integer_semantics_at_every_width() {
    for ty in [
        IntegerType::I8,
        IntegerType::I16,
        IntegerType::I32,
        IntegerType::I64,
        IntegerType::U8,
        IntegerType::U16,
        IntegerType::U32,
        IntegerType::U64,
    ] {
        let scalar = |value| ScalarValue::integer(value, ty).unwrap();
        let (min, max) = ty.bounds();
        for (op, lhs, rhs, expected) in [
            (BinaryOp::Add, 40, 2, Ok(scalar(42))),
            (BinaryOp::Sub, 44, 2, Ok(scalar(42))),
            (BinaryOp::Mul, 6, 7, Ok(scalar(42))),
            (BinaryOp::Div, 84, 2, Ok(scalar(42))),
            (BinaryOp::Rem, 43, 2, Ok(scalar(1))),
            (
                BinaryOp::Add,
                max,
                1,
                Err(ConstEvalError::Scalar(ArithmeticError::Overflow.into())),
            ),
            (
                BinaryOp::Sub,
                min,
                1,
                Err(ConstEvalError::Scalar(ArithmeticError::Overflow.into())),
            ),
            (
                BinaryOp::Mul,
                max,
                2,
                Err(ConstEvalError::Scalar(ArithmeticError::Overflow.into())),
            ),
            (
                BinaryOp::Div,
                1,
                0,
                Err(ConstEvalError::Scalar(
                    ArithmeticError::DivisionByZero.into(),
                )),
            ),
            (
                BinaryOp::Rem,
                1,
                0,
                Err(ConstEvalError::Scalar(
                    ArithmeticError::RemainderByZero.into(),
                )),
            ),
            (BinaryOp::BitAnd, 43, 42, Ok(scalar(42))),
            (BinaryOp::Shl, 21, 1, Ok(scalar(42))),
            (BinaryOp::Shr, 84, 1, Ok(scalar(42))),
            (BinaryOp::Eq, max, max, Ok(ScalarValue::Bool(true))),
            (BinaryOp::Lt, min, max, Ok(ScalarValue::Bool(true))),
        ] {
            assert_eq!(
                binary(op, scalar(lhs), scalar(rhs)),
                Some(expected),
                "{ty:?} {op:?}"
            );
        }
        let (bits, signed) = ty.layout();
        assert_eq!(
            binary(BinaryOp::Shl, scalar(1), scalar(i128::from(bits))),
            Some(Ok(scalar(1)))
        );
        if signed {
            assert_eq!(
                binary(BinaryOp::Shr, scalar(1), scalar(-1)),
                Some(Err(ConstEvalError::Scalar(ScalarError::ShiftOutOfRange)))
            );
        }
        assert_eq!(
            integer_value(IntegerOp::BitNot, 0, 0, ty),
            Ok(scalar(if signed { -1 } else { max }))
        );
        if signed {
            for op in [BinaryOp::Div, BinaryOp::Rem] {
                assert_eq!(
                    binary(op, scalar(min), scalar(-1)),
                    Some(Err(ConstEvalError::Scalar(
                        ArithmeticError::Overflow.into()
                    )))
                );
            }
            assert_eq!(
                integer_value(IntegerOp::Sub, 0, min, ty),
                Err(ConstEvalError::Scalar(ArithmeticError::Overflow.into()))
            );
        }
    }
}
