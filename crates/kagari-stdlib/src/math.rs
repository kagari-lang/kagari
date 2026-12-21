//! Exact bindings for extended float math and integer number theory.
mod integer;

#[cfg(test)]
mod tests;

use kagari_exec::numeric_exec::{method::UnaryMath, payload::operation::FloatType};
use kagari_runtime::native::bundled::{CompactBinding, NativeModule};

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

macro_rules! float_policies {
    ($float:ident, $log:ident, $lerp:ident) => {
        fn $log(value: $float, base: $float) -> $float {
            if base <= 0.0 || base == 1.0 || value < 0.0 {
                return $float::NAN;
            }
            value.ln() / base.ln()
        }

        fn $lerp(value: $float, target: $float, t: $float) -> $float {
            if t == 0.0 {
                value
            } else if t == 1.0 {
                target
            } else {
                value + (target - value) * t
            }
        }
    };
}

float_policies!(f32, log_f32, lerp_f32);
float_policies!(f64, log_f64, lerp_f64);

macro_rules! bind_float_math {
    ($m:ident, $float:ident, $width:ident, $powf:path, $powi:path, $log:path, $lerp:path) => {{
        let header = concat!("impl FloatMath for ", stringify!($float));
        let leaf = |op| CompactBinding::unary_math(FloatType::$width, op);
        $m.method(header, "sin", leaf(UnaryMath::Sin));
        $m.method(header, "cos", leaf(UnaryMath::Cos));
        $m.method(header, "tan", leaf(UnaryMath::Tan));
        $m.method(header, "asin", $float::asin);
        $m.method(header, "acos", $float::acos);
        $m.method(header, "atan", $float::atan);
        $m.method(header, "exp", $float::exp);
        $m.method(header, "ln", $float::ln);
        $m.method(header, "atan2", $float::atan2);
        $m.method(header, "powf", $powf);
        $m.method(header, "powi", $powi);
        $m.method(header, "log2", $float::log2);
        $m.method(header, "log10", $float::log10);
        $m.method(header, "log", $log);
        $m.method(header, "exp2", $float::exp2);
        $m.method(header, "exp_m1", $float::exp_m1);
        $m.method(header, "ln_1p", $float::ln_1p);
        $m.method(header, "cbrt", $float::cbrt);
        $m.method(header, "hypot", $float::hypot);
        $m.method(header, "sinh", $float::sinh);
        $m.method(header, "cosh", $float::cosh);
        $m.method(header, "tanh", $float::tanh);
        $m.method(header, "asinh", $float::asinh);
        $m.method(header, "acosh", $float::acosh);
        $m.method(header, "atanh", $float::atanh);
        $m.method(header, "signum", $float::signum);
        $m.method(header, "to_radians", $float::to_radians);
        $m.method(header, "to_degrees", $float::to_degrees);
        $m.method(header, "lerp", $lerp);
    }};
}

pub(crate) fn register(m: &mut NativeModule) {
    m.function("gcd", integer::gcd);
    m.function("lcm", integer::lcm);
    bind_float_math!(m, f32, F32, powf_f32, powi_f32, log_f32, lerp_f32);
    bind_float_math!(m, f64, F64, powf_f64, powi_f64, log_f64, lerp_f64);
}
