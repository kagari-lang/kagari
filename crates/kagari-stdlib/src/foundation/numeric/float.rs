//! Width-matched float utilities use ordinary exact scalar native bindings.
use crate::{
    foundation::numeric::binding::{binary, unary},
    source::Binding,
};
use kagari_runtime::{
    error::{RuntimeError, trap::TrapReason},
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding},
        scalar::NativeScalar,
        types::Type,
    },
};

macro_rules! float_operations {
    ($float:ident, $bits:ident) => {{
        let scalar = Type::scalar($float::abi_type());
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
                NativeBinding::new(
                    vec![Codec::Exact(scalar.clone()); 3],
                    Codec::Exact(scalar.clone()),
                    |cx| {
                        let value = $float::decode(cx.argument(0)?)?;
                        let min = $float::decode(cx.argument(1)?)?;
                        let max = $float::decode(cx.argument(2)?)?;
                        if min.is_nan() || max.is_nan() || min > max {
                            return Err(RuntimeError::from(TrapReason::Provider(
                                concat!(
                                    stringify!($float),
                                    "::clamp requires non-NaN bounds with min <= max"
                                )
                                .into(),
                            )));
                        }
                        Ok(value.clamp(min, max).encode())
                    },
                ),
            ),
            ("to_bits", unary($float::to_bits)),
            ("from_bits", unary($float::from_bits)),
        ]
    }};
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (header, operations) in [
        ("impl f32", float_operations!(f32, u32)),
        ("impl f64", float_operations!(f64, u64)),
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
