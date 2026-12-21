//! Direct results of installed numeric methods use canonical scalar words.
use super::{Fault, NativeFault};
use crate::scalar::Scalar;
use kagari_exec::numeric_exec::{method::NumericMethod, payload::operation::FloatType};
use kagari_types::scalar::BuiltinType;
use std::cmp::Ordering;

pub(super) fn evaluate(method: NumericMethod, args: &[u64]) -> Result<u64, Fault> {
    let x = args[0];
    let rhs = || args[1];
    match method {
        NumericMethod::Math(FloatType::F32, op) => Ok(op.f32()(decode::<f32>(x)?).encode()),
        NumericMethod::Math(FloatType::F64, op) => Ok(op.f64()(decode::<f64>(x)?).encode()),
        NumericMethod::Integer(contract) => Ok(contract.evaluate(x, rhs()).0 as u64),
        NumericMethod::Abs(FloatType::F32) => Ok(decode::<f32>(x)?.abs().encode()),
        NumericMethod::Abs(FloatType::F64) => Ok(decode::<f64>(x)?.abs().encode()),
        NumericMethod::Sqrt(FloatType::F32) => Ok(decode::<f32>(x)?.sqrt().encode()),
        NumericMethod::Sqrt(FloatType::F64) => Ok(decode::<f64>(x)?.sqrt().encode()),
        NumericMethod::Min(ty) | NumericMethod::Max(ty) | NumericMethod::Clamp(ty) => {
            let hi = || args[2];
            match ty {
                BuiltinType::F32 => range::<f32>(method, x, rhs(), hi),
                BuiltinType::F64 => range::<f64>(method, x, rhs(), hi),
                _ if ty.integer_layout().expect("integer domain").1 => {
                    range::<i64>(method, x, rhs(), hi)
                }
                _ => range::<u64>(method, x, rhs(), hi),
            }
        }
    }
}

fn decode<T: Scalar>(bits: u64) -> Result<T, Fault> {
    T::decode(bits).ok_or_else(|| NativeFault::InvalidScalar.into_fault())
}

fn range<T: Scalar + PartialOrd>(
    method: NumericMethod,
    x: u64,
    y: u64,
    upper: impl FnOnce() -> u64,
) -> Result<u64, Fault> {
    let lhs = decode::<T>(x)?;
    let rhs = decode::<T>(y)?;
    Ok(match method {
        NumericMethod::Clamp(_) => {
            let z = upper();
            let high = decode::<T>(z)?;
            if matches!(rhs.partial_cmp(&high), None | Some(Ordering::Greater)) {
                return Err(Fault::InvalidClampBounds);
            }
            if lhs < rhs {
                y
            } else if lhs > high {
                z
            } else {
                x
            }
        }
        NumericMethod::Min(_) | NumericMethod::Max(_) => {
            // Prefer the numeric argument when exactly one input is NaN.
            let take_rhs = if matches!(method, NumericMethod::Min(_)) {
                rhs < lhs
            } else {
                rhs > lhs
            };
            if take_rhs || lhs.partial_cmp(&lhs).is_none() {
                y
            } else {
                x
            }
        }
        _ => unreachable!("range method"),
    })
}
