//! Installed fixed-width integer policies reuse the shared runtime arithmetic.
use crate::native::{
    binding::Operation,
    bundled::{Binding, NativeModule, core::numeric::scalar_name},
};
use kagari_exec::numeric_exec::method::{IntegerMethodContract, NumericMethod};
use kagari_types::{integer::IntegerMethod, scalar::BuiltinType};

const INTEGERS: [BuiltinType; 8] = [
    BuiltinType::I8,
    BuiltinType::I16,
    BuiltinType::I32,
    BuiltinType::I64,
    BuiltinType::U8,
    BuiltinType::U16,
    BuiltinType::U32,
    BuiltinType::U64,
];

const METHODS: [(IntegerMethod, &str); 17] = [
    (IntegerMethod::WrappingAdd, "wrapping_add"),
    (IntegerMethod::WrappingSub, "wrapping_sub"),
    (IntegerMethod::WrappingMul, "wrapping_mul"),
    (IntegerMethod::CheckedAdd, "checked_add"),
    (IntegerMethod::CheckedSub, "checked_sub"),
    (IntegerMethod::CheckedMul, "checked_mul"),
    (IntegerMethod::CheckedDiv, "checked_div"),
    (IntegerMethod::CheckedRem, "checked_rem"),
    (IntegerMethod::OverflowingAdd, "overflowing_add"),
    (IntegerMethod::OverflowingSub, "overflowing_sub"),
    (IntegerMethod::OverflowingMul, "overflowing_mul"),
    (IntegerMethod::SaturatingAdd, "saturating_add"),
    (IntegerMethod::SaturatingSub, "saturating_sub"),
    (IntegerMethod::SaturatingMul, "saturating_mul"),
    (IntegerMethod::WrappingAddSigned, "wrapping_add_signed"),
    (IntegerMethod::RotateLeft, "rotate_left"),
    (IntegerMethod::RotateRight, "rotate_right"),
];

pub(super) fn register(bindings: &mut NativeModule) {
    for receiver in INTEGERS {
        let header = format!("impl {}", scalar_name(receiver));
        for (operation, name) in METHODS {
            let Some(contract) = IntegerMethodContract::new(operation, receiver) else {
                continue;
            };
            bindings.bind(Binding::method(
                header.clone(),
                name,
                Operation::numeric(NumericMethod::Integer(contract)),
            ));
        }
    }
}
