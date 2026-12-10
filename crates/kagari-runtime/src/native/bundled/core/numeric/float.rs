//! Width-matched float utilities use ordinary exact scalar native bindings.
use crate::native::bundled::{
    Binding,
    scalars::{binary, ternary, unary},
};

macro_rules! float_operations {
    ($float:ident) => {
        [
            ("abs", unary($float::abs)),
            ("sqrt", unary($float::sqrt)),
            ("floor", unary($float::floor)),
            ("ceil", unary($float::ceil)),
            ("round", unary($float::round)),
            ("trunc", unary($float::trunc)),
            ("fract", unary($float::fract)),
            ("is_nan", unary($float::is_nan)),
            ("is_infinite", unary($float::is_infinite)),
            ("is_finite", unary($float::is_finite)),
            ("min", binary($float::min)),
            ("max", binary($float::max)),
            (
                "clamp",
                ternary(|value: $float, min: $float, max: $float| {
                    if min.is_nan() || max.is_nan() || min > max {
                        return Err(concat!(
                            stringify!($float),
                            "::clamp requires non-NaN bounds with min <= max"
                        ));
                    }
                    Ok(value.clamp(min, max))
                }),
            ),
            ("to_bits", unary($float::to_bits)),
            ("from_bits", unary($float::from_bits)),
        ]
    };
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (header, operations) in [
        ("impl f32", float_operations!(f32)),
        ("impl f64", float_operations!(f64)),
    ] {
        for (name, binding) in operations {
            bindings.push(binding.method(header, name));
        }
    }
}
