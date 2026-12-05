//! Width-matched Rust math with explicit power unit and integer-parity semantics.
use kagari_runtime::native::{
    assembly::authoring::PendingBinding,
    bundled::{
        Binding,
        scalars::{binary, unary},
    },
};

fn powf_f32(base: f32, exponent: f32) -> f32 {
    if exponent == 0.0 || base == 1.0 {
        return 1.0;
    }
    if base.is_nan() || exponent.is_nan() {
        return f32::NAN;
    }
    base.powf(exponent)
}

fn powf_f64(base: f64, exponent: f64) -> f64 {
    if exponent == 0.0 || base == 1.0 {
        return 1.0;
    }
    if base.is_nan() || exponent.is_nan() {
        return f64::NAN;
    }
    base.powf(exponent)
}

fn powi_f32(base: f32, exponent: i32) -> f32 {
    if exponent == 0 {
        return 1.0;
    }
    if base.is_nan() {
        return f32::NAN;
    }
    let absolute = base.abs();
    let magnitude = if absolute == 1.0 {
        1.0
    } else {
        absolute.powi(exponent)
    };
    // Some host powi implementations lose odd parity for large i32 exponents.
    if base.is_sign_negative() && exponent & 1 != 0 {
        -magnitude
    } else {
        magnitude
    }
}

fn powi_f64(base: f64, exponent: i32) -> f64 {
    if exponent == 0 {
        return 1.0;
    }
    if base.is_nan() {
        return f64::NAN;
    }
    let absolute = base.abs();
    let magnitude = if absolute == 1.0 {
        1.0
    } else {
        absolute.powi(exponent)
    };
    if base.is_sign_negative() && exponent & 1 != 0 {
        -magnitude
    } else {
        magnitude
    }
}

macro_rules! math_operations {
    ($float:ident, $powf:path, $powi:path) => {
        [
            ("sin", unary($float::sin)),
            ("cos", unary($float::cos)),
            ("tan", unary($float::tan)),
            ("asin", unary($float::asin)),
            ("acos", unary($float::acos)),
            ("atan", unary($float::atan)),
            ("exp", unary($float::exp)),
            ("ln", unary($float::ln)),
            ("atan2", binary($float::atan2)),
            ("powf", binary($powf)),
            ("powi", binary($powi)),
        ]
    };
}

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (header, operations) in [
        (
            "impl FloatMath for f32",
            math_operations!(f32, powf_f32, powi_f32),
        ),
        (
            "impl FloatMath for f64",
            math_operations!(f64, powf_f64, powi_f64),
        ),
    ] {
        for (name, binding) in operations {
            bindings.push(Binding::method(
                header,
                name,
                PendingBinding::implementation_send(binding),
            ));
        }
    }
}
