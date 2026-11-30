//! Width-matched float utilities use ordinary exact scalar native bindings.
use crate::{
    foundation::numeric::binding::{binary, unary},
    source::Binding,
};
use kagari_runtime::{
    error::{RuntimeError, trap::TrapReason},
    native::{
        assembly::{authoring::PendingBinding, draft::ModuleDraft},
        binding::{Codec, NativeBinding, NativeResult},
        declarations::MethodDecl,
        scalar::NativeScalar,
        types::Type,
    },
};

fn documentation(description: &str, parameters: &str, expression: &str) -> String {
    format!(
        "{description}\n\nOperands must match the declared types exactly; f32 operations do not widen to f64. The receiver and arguments are evaluated once, left to right. Domain NaNs are returned normally, not converted into arithmetic traps; arithmetic NaN signs and payloads are not guaranteed. Runtime errors still propagate.\n\n# Examples\n\n```kgr\nfn example({parameters}) {{ val result = {expression}; }}\n```"
    )
}

#[derive(Clone, Copy)]
enum Signature {
    Unary,
    Predicate,
    Binary,
    Clamp,
    ToBits,
    FromBits,
}

macro_rules! float_operations {
    ($float:ident, $bits:ident) => {{
        let scalar = Type::scalar($float::abi_type());
        [
                (
                    "abs",
                    Signature::Unary,
                    "Return the absolute value at the receiver's width. Negative zero becomes positive zero and either infinity becomes positive infinity. NaN returns NaN without a payload guarantee.",
                    unary($float::abs),
                ),
                (
                    "sqrt",
                    Signature::Unary,
                    "Return the correctly rounded square root at the receiver's width. Negative nonzero inputs, including negative infinity, return NaN. Positive infinity stays positive infinity, negative zero remains negative zero, and NaN returns NaN.",
                    unary($float::sqrt),
                ),
                (
                    "floor",
                    Signature::Unary,
                    "Return the greatest integral float less than or equal to the receiver, rounding toward negative infinity. Signed zero and infinities are retained; NaN returns NaN. The result remains a float, not an integer conversion.",
                    unary($float::floor),
                ),
                (
                    "ceil",
                    Signature::Unary,
                    "Return the least integral float greater than or equal to the receiver, rounding toward positive infinity. Signed zero and infinities are retained; NaN returns NaN. The result remains a float, not an integer conversion.",
                    unary($float::ceil),
                ),
                (
                    "round",
                    Signature::Unary,
                    "Return the nearest integral float, rounding halfway cases away from zero. Signed zero and infinities are retained; NaN returns NaN. The result remains a float, not an integer conversion.",
                    unary($float::round),
                ),
                (
                    "trunc",
                    Signature::Unary,
                    "Return the integral part as a float, rounding toward zero. Signed zero and infinities are retained; NaN returns NaN. The result remains a float, not an integer conversion.",
                    unary($float::trunc),
                ),
                (
                    "fract",
                    Signature::Unary,
                    "Return the fractional part using the matching Rust primitive: self - self.trunc(). Negative nonintegral inputs have negative fractions. Infinite inputs and NaN return NaN; zero signs follow that subtraction rather than a separate sign-preservation rule.",
                    unary($float::fract),
                ),

                (
                    "is_nan",
                    Signature::Predicate,
                    "Return true exactly when the receiver is NaN, including quiet and signaling NaN bit patterns. Infinities, finite values, subnormals and either signed zero return false. No NaN payload comparison is performed.",
                    unary($float::is_nan),
                ),
                (
                    "is_infinite",
                    Signature::Predicate,
                    "Return true exactly for positive or negative infinity. NaNs, finite values, subnormals and either signed zero return false.",
                    unary($float::is_infinite),
                ),
                (
                    "is_finite",
                    Signature::Predicate,
                    "Return true for finite values, including subnormals and either signed zero. Positive infinity, negative infinity and every NaN return false.",
                    unary($float::is_finite),
                ),

                (
                    "min",
                    Signature::Binary,
                    "Return the smaller operand using Rust's NaN-ignoring float contract, not total ordering. If exactly one operand is NaN, return the other; if both are NaN, return NaN. Equal positive and negative zero operands may return either sign. Infinities compare normally.",
                    binary($float::min),
                ),
                (
                    "max",
                    Signature::Binary,
                    "Return the larger operand using Rust's NaN-ignoring float contract, not total ordering. If exactly one operand is NaN, return the other; if both are NaN, return NaN. Equal positive and negative zero operands may return either sign. Infinities compare normally.",
                    binary($float::max),
                ),
            (
                "clamp",
                Signature::Clamp,
                "Restrict the receiver to the inclusive bounds using Rust's float clamp. A NaN bound or min > max returns ScriptTrap, never a host panic; bounds are validated even when the receiver is NaN. Infinite bounds are legal. With valid bounds a NaN receiver returns NaN, and an in-range receiver is retained, including negative zero. Equal opposite-signed zero bounds are valid. This is not a max/min composition.",
                NativeBinding::new(
                        vec![Codec::Exact(scalar.clone()); 3],
                        Codec::Exact(scalar.clone()),
                        |cx| {
                            let value = $float::decode(cx.argument(0)?)?;
                            let min = $float::decode(cx.argument(1)?)?;
                            let max = $float::decode(cx.argument(2)?)?;
                            if min.is_nan() || max.is_nan() || min > max {
                                return Err(RuntimeError::from(TrapReason::Provider(concat!(stringify!($float), "::clamp requires non-NaN bounds with min <= max").into())));
                            }
                            Ok(value.clamp(min, max).encode())
                        },
                    ),
            ),
            (
                "to_bits",
                Signature::ToBits,
                concat!("Reinterpret the receiver's IEEE 754 bit pattern as ", stringify!($bits), ", without a numeric cast. Every bit is retained, including zero signs, subnormals, infinities and quiet/signaling NaN signs and payloads. An immediate ", stringify!($float), "::from_bits(bits).to_bits() round trip preserves bits exactly; subsequent arithmetic, casts, formatting and math need not preserve NaN payloads. No signaling-NaN exception mode is introduced."),
                unary($float::to_bits),
            ),
            (
                "from_bits",
                Signature::FromBits,
                concat!("Reinterpret ", stringify!($bits), " bits as an IEEE 754 ", stringify!($float), ", without a numeric cast. Every bit pattern is accepted, including signed zeros, subnormals, infinities and quiet/signaling NaNs. An immediate ", stringify!($float), "::from_bits(bits).to_bits() round trip preserves every sign and payload bit; subsequent arithmetic, casts, formatting and math need not preserve NaN payloads. No signaling-NaN exception mode is introduced."),
                unary($float::from_bits),
            ),
        ]
    }};
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (header, operations) in [
        ("impl f32", float_operations!(f32, u32)),
        ("impl f64", float_operations!(f64, u64)),
    ] {
        for (name, _, _, binding) in operations {
            bindings.push(Binding::method(
                header,
                name,
                PendingBinding::implementation_send(binding),
            ));
        }
    }
}

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    for (receiver, bit_width, scalar, bits, operations) in [
        (
            "f32",
            "u32",
            Type::scalar(f32::abi_type()),
            Type::scalar(u32::abi_type()),
            float_operations!(f32, u32),
        ),
        (
            "f64",
            "u64",
            Type::scalar(f64::abi_type()),
            Type::scalar(u64::abi_type()),
            float_operations!(f64, u64),
        ),
    ] {
        module.inherent(scalar.clone(), |methods| {
            for (name, signature, description, binding) in operations {
                methods.define(
                    signature
                        .declaration(name, description, &scalar, &bits, receiver, bit_width)
                        .implementation_send(binding),
                )?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

impl Signature {
    fn declaration(
        self,
        name: &str,
        description: &str,
        scalar: &Type,
        bits: &Type,
        receiver: &str,
        bit_width: &str,
    ) -> MethodDecl {
        let instance = || MethodDecl::instance(name);
        let (declaration, parameters, expression) = match self {
            Self::Unary | Self::Predicate | Self::ToBits => {
                let result = match self {
                    Self::Predicate => Type::bool(),
                    Self::ToBits => bits.clone(),
                    _ => scalar.clone(),
                };
                (
                    instance().returns(result),
                    format!("value: {receiver}"),
                    format!("value.{name}()"),
                )
            }
            Self::Binary => (
                instance()
                    .parameter("other", scalar.clone())
                    .returns(scalar.clone()),
                format!("value: {receiver}, other: {receiver}"),
                format!("value.{name}(other)"),
            ),
            Self::Clamp => (
                instance()
                    .parameter("min", scalar.clone())
                    .parameter("max", scalar.clone())
                    .returns(scalar.clone()),
                format!("value: {receiver}, min: {receiver}, max: {receiver}"),
                "value.clamp(min, max)".into(),
            ),
            Self::FromBits => (
                MethodDecl::static_method(name)
                    .parameter("bits", bits.clone())
                    .returns(scalar.clone()),
                format!("bits: {bit_width}"),
                format!("{receiver}::from_bits(bits)"),
            ),
        };
        declaration.documentation(documentation(description, &parameters, &expression))
    }
}
