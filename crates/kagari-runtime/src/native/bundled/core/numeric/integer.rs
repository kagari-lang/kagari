//! Installed fixed-width integer policies reuse the shared runtime arithmetic.
use crate::{
    error::RuntimeError,
    native::{
        assembly::authoring::{PendingBinding, SealedPreparation},
        binding::{Codec, NativeBinding, NativeResult},
        context::NativeCall,
        types::Type,
    },
    numeric,
    value::view::ValueView,
};
use crate::{
    native::bundled::core::identity,
    native::bundled::core::{
        enumerations::value::{self as enums, EnumSymbols},
        numeric::scalar_name,
    },
    native::bundled::{Binding, CompactBinding},
};
use kagari_base::identity::DefinitionKind;
use kagari_exec::numeric_exec::method::IntegerMethodContract;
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

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    for receiver in INTEGERS {
        let header = format!("impl {}", scalar_name(receiver));
        for (operation, name) in METHODS {
            let Some(contract) = IntegerMethodContract::new(operation, receiver) else {
                continue;
            };
            bindings.push(
                Binding::method(
                    header.clone(),
                    name,
                    PendingBinding::implementation_with_send(move |view| {
                        binding(view, operation, contract)
                    }),
                )
                .with_compact(CompactBinding::integer(contract, operation)),
            );
        }
    }
}

fn binding(
    view: &SealedPreparation<'_>,
    operation: IntegerMethod,
    contract: IntegerMethodContract,
) -> NativeResult<NativeBinding> {
    let [receiver, rhs] = contract.parameters();
    let scalar = Type::scalar(receiver);
    let parameters = [
        Codec::Exact(scalar.clone()),
        Codec::Exact(Type::scalar(rhs)),
    ];
    if operation.checked() {
        let option = view
            .catalog()
            .type_reference(&identity::type_id("Option", DefinitionKind::Enum))?;
        let result = option.apply([scalar])?;
        let symbols = EnumSymbols::new(view.catalog(), &[enums::OPTION])?;
        return Ok(NativeBinding::new(
            parameters,
            Codec::Exact(result),
            move |cx| {
                let value = invoke(cx, operation, receiver)?;
                let applied = cx.result_type_argument()?;
                let (some, none) = symbols.option_members()?;
                match value {
                    Some(value) => cx.allocate_enum(&applied, some, &[value]),
                    None => cx.allocate_enum(&applied, none, &[]),
                }
            },
        ));
    }
    let result = if operation.overflowing() {
        Type::tuple([scalar, Type::bool()])?
    } else {
        scalar
    };
    Ok(NativeBinding::new(
        parameters,
        Codec::Exact(result),
        move |cx| {
            invoke(cx, operation, receiver)?
                .ok_or_else(|| RuntimeError::module_validation("integer policy result missing"))
        },
    ))
}

fn invoke<'call>(
    cx: &mut NativeCall<'call>,
    operation: IntegerMethod,
    receiver: BuiltinType,
) -> NativeResult<Option<ValueView<'call>>> {
    let arguments = [cx.argument(0)?, cx.argument(1)?];
    let Some((value, overflow)) = numeric::integer_method(operation, receiver, &arguments)? else {
        return Ok(None);
    };
    Ok(Some(if operation.overflowing() {
        cx.allocate_tuple(&[value, ValueView::from(overflow)])?
    } else {
        value
    }))
}
