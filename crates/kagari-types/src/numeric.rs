//! Numeric casts shared by compile-time and runtime evaluation.
use crate::{integer, scalar::IntegerType};

#[derive(Debug, Clone, Copy)]
pub enum Number {
    Integer(i128),
    F32(f32),
    F64(f64),
}

#[derive(Debug, Clone, Copy)]
pub enum NumberType {
    Integer(IntegerType),
    F32,
    F64,
}

#[inline]
pub fn cast(value: Number, target: NumberType) -> Number {
    match target {
        NumberType::Integer(domain) => Number::Integer(match value {
            Number::Integer(value) => {
                let (bits, signed) = domain.layout();
                integer::wrap(value, bits, signed)
            }
            Number::F32(value) => float_to_integer(f64::from(value), domain),
            Number::F64(value) => float_to_integer(value, domain),
        }),
        NumberType::F32 => Number::F32(match value {
            Number::Integer(v) => v as f32,
            Number::F32(v) => v,
            Number::F64(v) => v as f32,
        }),
        NumberType::F64 => Number::F64(match value {
            Number::Integer(v) => v as f64,
            Number::F32(v) => f64::from(v),
            Number::F64(v) => v,
        }),
    }
}

/// Rust's exact-width casts truncate toward zero, saturate out-of-range
/// inputs and map NaN to zero. An f32 promotes to f64 without rounding.
#[inline]
pub fn float_to_integer(value: f64, domain: IntegerType) -> i128 {
    match domain {
        IntegerType::I8 => i128::from(value as i8),
        IntegerType::I16 => i128::from(value as i16),
        IntegerType::I32 => i128::from(value as i32),
        IntegerType::I64 => i128::from(value as i64),
        IntegerType::U8 => i128::from(value as u8),
        IntegerType::U16 => i128::from(value as u16),
        IntegerType::U32 => i128::from(value as u32),
        IntegerType::U64 => i128::from(value as u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_cast_boundaries_match_rust() {
        macro_rules! check {
            ($ty:ty, $domain:ident) => {{
                for value in [
                    f64::NAN,
                    f64::NEG_INFINITY,
                    f64::INFINITY,
                    -1e30,
                    1e30,
                    -257.9,
                    -128.9,
                    -1.9,
                    -0.0,
                    0.9,
                    127.9,
                    255.9,
                    256.9,
                    9223372036854775808.0,
                    18446744073709551616.0,
                ] {
                    let domain = IntegerType::$domain;
                    let target = NumberType::Integer(domain);
                    let (min, max) = domain.bounds();
                    let Number::Integer(actual) = cast(Number::F64(value), target) else {
                        panic!()
                    };
                    assert_eq!(actual, (value as i128).clamp(min, max));
                    assert_eq!(actual, (value as $ty) as i128);
                    let Number::Integer(actual) = cast(Number::F32(value as f32), target) else {
                        panic!()
                    };
                    assert_eq!(actual, ((value as f32) as $ty) as i128);
                }
            }};
        }

        check!(i8, I8);
        check!(i16, I16);
        check!(i32, I32);
        check!(i64, I64);
        check!(u8, U8);
        check!(u16, U16);
        check!(u32, U32);
        check!(u64, U64);
    }
}
