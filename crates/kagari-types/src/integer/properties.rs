use super::{IntegerMethod, IntegerOp, arithmetic_method, integer_operation};
use crate::{arithmetic::ArithmeticError, scalar::error::ScalarError};
use proptest::{
    prelude::{ProptestConfig, any},
    prop_assert_eq, prop_oneof, proptest,
    strategy::Just,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn property_i64_policies_preserve_value_and_trap_order(
        lhs in prop_oneof![any::<i64>(), Just(i64::MIN)],
        rhs in prop_oneof![any::<i64>(), -65..=65i64],
    ) {
        let run = |op| integer_operation(op, i128::from(lhs), i128::from(rhs), 64, true);
        let exact = i128::from(lhs) + i128::from(rhs);
        prop_assert_eq!(
            run(IntegerOp::Add),
            i64::try_from(exact)
                .map(i128::from)
                .map_err(|_| ArithmeticError::Overflow.into())
        );
        let wide_lhs = i128::from(lhs);
        let wide_rhs = i128::from(rhs);
        for (op, zero_error) in [
            (IntegerOp::Div, ArithmeticError::DivisionByZero),
            (IntegerOp::Rem, ArithmeticError::RemainderByZero),
        ] {
            let expected = if rhs == 0 {
                Err(zero_error.into())
            } else if lhs == i64::MIN && rhs == -1 {
                Err(ArithmeticError::Overflow.into())
            } else if op == IntegerOp::Div {
                Ok(wide_lhs / wide_rhs)
            } else {
                Ok(wide_lhs % wide_rhs)
            };
            prop_assert_eq!(run(op), expected);
        }
        for (op, shifted) in [
            (IntegerOp::Shl, lhs.wrapping_shl(rhs as u32)),
            (IntegerOp::Shr, lhs.wrapping_shr(rhs as u32)),
        ] {
            let expected = if rhs < 0 {
                Err(ScalarError::ShiftOutOfRange)
            } else {
                Ok(i128::from(shifted))
            };
            prop_assert_eq!(run(op), expected);
        }
    }

    #[test]
    fn property_u64_multiply_preserves_value_and_overflow_flag(
        lhs in prop_oneof![any::<u64>(), 0..=u64::from(u32::MAX)],
        rhs in prop_oneof![any::<u64>(), 0..=u64::from(u32::MAX)],
    ) {
        let full = u128::from(lhs) * u128::from(rhs);
        let overflow = full > u128::from(u64::MAX);
        for (policy, expected) in [
            (IntegerMethod::WrappingMul, full as u64),
            (IntegerMethod::SaturatingMul, u64::try_from(full).unwrap_or(u64::MAX)),
        ] {
            prop_assert_eq!(
                arithmetic_method(policy, i128::from(lhs), i128::from(rhs), 64, false),
                (i128::from(expected), overflow)
            );
        }
    }
}
