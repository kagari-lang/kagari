//! Width-matched float utilities use ordinary exact scalar native bindings.
use crate::native::{
    binding::Operation,
    bundled::{Binding, NativeModule},
};
use kagari_exec::{
    abi::leaf,
    numeric_exec::{method::NumericMethod, payload::operation::FloatType},
};

macro_rules! float_operations {
    ($bindings:ident, $float:ident, $width:ident, $module:ident) => {{
        let header = concat!("impl ", stringify!($float));
        $bindings.extend([
            Binding::method(
                header,
                "abs",
                Operation::numeric(NumericMethod::Abs(FloatType::$width)),
            ),
            Binding::method(
                header,
                "sqrt",
                Operation::numeric(NumericMethod::Sqrt(FloatType::$width)),
            ),
            Binding::method(header, "floor", $float::floor),
            Binding::method(header, "ceil", $float::ceil),
            Binding::method(header, "round", $float::round),
            Binding::method(header, "trunc", $float::trunc),
            Binding::method(header, "fract", $float::fract),
            Binding::method(header, "is_nan", $float::is_nan),
            Binding::method(header, "is_infinite", $float::is_infinite),
            Binding::method(header, "is_finite", &leaf::$module::IS_FINITE),
            Binding::method(
                header,
                "min",
                Operation::numeric(NumericMethod::Min(FloatType::$width.builtin_type())),
            ),
            Binding::method(
                header,
                "max",
                Operation::numeric(NumericMethod::Max(FloatType::$width.builtin_type())),
            ),
            Binding::method(
                header,
                "clamp",
                Operation::numeric(NumericMethod::Clamp(FloatType::$width.builtin_type())),
            ),
            Binding::method(header, "to_bits", $float::to_bits),
            Binding::method(header, "from_bits", $float::from_bits),
        ]);
    }};
}

pub(super) fn register(bindings: &mut NativeModule) {
    float_operations!(bindings, f32, F32, single);
    float_operations!(bindings, f64, F64, double);
}
