//! Exact bindings for extended float math and integer number theory.
mod integer;

#[cfg(test)]
mod tests;

use std::marker::PhantomData;

use kagari_runtime::{
    compact::{NativeCtx, NativeFault, NativeFn},
    native::bundled::{
        Binding, CompactBinding,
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

struct Lerp<T>(PhantomData<T>);

macro_rules! float_policies {
    ($float:ident, $log:ident) => {
        fn $log(value: $float, base: $float) -> $float {
            if base <= 0.0 || base == 1.0 || value < 0.0 {
                return $float::NAN;
            }
            value.ln() / base.ln()
        }

        impl NativeFn for Lerp<$float> {
            type Args = ($float, $float, $float);
            type Output = $float;

            fn call(
                _: &mut NativeCtx<'_, '_>,
                (value, target, t): Self::Args,
            ) -> Result<$float, NativeFault> {
                Ok(if t == 0.0 {
                    value
                } else if t == 1.0 {
                    target
                } else {
                    value + (target - value) * t
                })
            }
        }
    };
}

float_policies!(f32, log_f32);
float_policies!(f64, log_f64);

macro_rules! bind_float_math {
    ($bindings:ident, $float:ident, $powf:path, $powi:path, $log:path) => {{
        let header = concat!("impl FloatMath for ", stringify!($float));
        let operations = [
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
            ("log2", unary($float::log2)),
            ("log10", unary($float::log10)),
            ("log", binary($log)),
            ("exp2", unary($float::exp2)),
            ("exp_m1", unary($float::exp_m1)),
            ("ln_1p", unary($float::ln_1p)),
            ("cbrt", unary($float::cbrt)),
            ("hypot", binary($float::hypot)),
            ("sinh", unary($float::sinh)),
            ("cosh", unary($float::cosh)),
            ("tanh", unary($float::tanh)),
            ("asinh", unary($float::asinh)),
            ("acosh", unary($float::acosh)),
            ("atanh", unary($float::atanh)),
            ("signum", unary($float::signum)),
            ("to_radians", unary($float::to_radians)),
            ("to_degrees", unary($float::to_degrees)),
        ];
        for (name, binding) in operations {
            $bindings.push(binding.method(header, name));
        }
        $bindings.push(Binding::method(
            header,
            "lerp",
            CompactBinding::typed::<Lerp<$float>>(),
        ));
    }};
}

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    integer::source_bindings(bindings);
    bind_float_math!(bindings, f32, powf_f32, powi_f32, log_f32);
    bind_float_math!(bindings, f64, powf_f64, powi_f64, log_f64);
}
