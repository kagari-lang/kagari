//! Width-matched float utilities use ordinary exact scalar native bindings.
use crate::native::{
    binding::{NativeFault, Operation},
    bundled::{Binding, NativeModule},
};
use kagari_exec::numeric_exec::payload::operation::FloatType;

macro_rules! float_operations {
    ($bindings:ident, $float:ident,$width:ident) => {{
        let header = concat!("impl ", stringify!($float));
        $bindings.extend([
            Binding::method(header, "abs", $float::abs),
            Binding::method(header, "sqrt", Operation::sqrt(FloatType::$width)),
            Binding::method(header, "floor", $float::floor),
            Binding::method(header, "ceil", $float::ceil),
            Binding::method(header, "round", $float::round),
            Binding::method(header, "trunc", $float::trunc),
            Binding::method(header, "fract", $float::fract),
            Binding::method(header, "is_nan", $float::is_nan),
            Binding::method(header, "is_infinite", $float::is_infinite),
            Binding::method(header, "is_finite", $float::is_finite),
            Binding::method(header, "min", $float::min),
            Binding::method(header, "max", $float::max),
            Binding::method(
                header,
                "clamp",
                |value: $float, min: $float, max: $float| {
                    if min.is_nan() || max.is_nan() || min > max {
                        return Err(NativeFault::Failed(concat!(
                            stringify!($float),
                            "::clamp requires non-NaN bounds with min <= max"
                        )));
                    }
                    Ok(value.clamp(min, max))
                },
            ),
            Binding::method(header, "to_bits", $float::to_bits),
            Binding::method(header, "from_bits", $float::from_bits),
        ]);
    }};
}

pub(super) fn register(bindings: &mut NativeModule) {
    float_operations!(bindings, f32, F32);
    float_operations!(bindings, f64, F64);
}
