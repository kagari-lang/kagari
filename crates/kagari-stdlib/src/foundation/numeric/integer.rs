//! Installed fixed-width integer policies reuse the shared runtime arithmetic.
use crate::{
    foundation::{
        enumeration,
        enumerations::value::{self as enums, EnumSymbols},
        numeric::scalar_name,
    },
    identity,
    source::Binding,
};
use kagari_common::identity::DefinitionKind;
use kagari_contract::numeric::method::IntegerMethodContract;
use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::{
            authoring::{PendingBinding, SealedPreparation},
            draft::ModuleDraft,
        },
        binding::{Codec, NativeBinding, NativeResult},
        context::NativeCall,
        declarations::MethodDecl,
        types::Type,
    },
    numeric,
    value::view::ValueView,
};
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

const METHODS: [(IntegerMethod, &str, &str); 17] = [
    (
        IntegerMethod::WrappingAdd,
        "wrapping_add",
        "Return the sum modulo 2^width, interpreted at the receiver's signedness. Arithmetic overflow wraps instead of trapping.",
    ),
    (
        IntegerMethod::WrappingSub,
        "wrapping_sub",
        "Return the difference modulo 2^width, interpreted at the receiver's signedness. Arithmetic overflow or unsigned underflow wraps instead of trapping.",
    ),
    (
        IntegerMethod::WrappingMul,
        "wrapping_mul",
        "Return the product modulo 2^width, interpreted at the receiver's signedness. Arithmetic overflow wraps instead of trapping.",
    ),
    (
        IntegerMethod::CheckedAdd,
        "checked_add",
        "Return Some(sum) when the sum fits the receiver's range, or None on arithmetic overflow instead of trapping.",
    ),
    (
        IntegerMethod::CheckedSub,
        "checked_sub",
        "Return Some(difference) when the difference fits the receiver's range, or None on arithmetic overflow or unsigned underflow instead of trapping.",
    ),
    (
        IntegerMethod::CheckedMul,
        "checked_mul",
        "Return Some(product) when the product fits the receiver's range, or None on arithmetic overflow instead of trapping.",
    ),
    (
        IntegerMethod::CheckedDiv,
        "checked_div",
        "Return Some(quotient), truncating toward zero. Return None for a zero divisor or signed MIN / -1 overflow instead of trapping.",
    ),
    (
        IntegerMethod::CheckedRem,
        "checked_rem",
        "Return Some(remainder) with the receiver's sign when nonzero. Return None for a zero divisor or signed MIN % -1, even though its mathematical remainder is zero, instead of trapping.",
    ),
    (
        IntegerMethod::OverflowingAdd,
        "overflowing_add",
        "Return (wrapped_sum, overflowed), wrapping modulo 2^width at the receiver's signedness. The flag reports arithmetic overflow in the receiver's range; signed overflow is not an unsigned carry flag. Overflow does not trap.",
    ),
    (
        IntegerMethod::OverflowingSub,
        "overflowing_sub",
        "Return (wrapped_difference, overflowed), wrapping modulo 2^width at the receiver's signedness. The flag reports arithmetic overflow in the receiver's range, including unsigned underflow; signed overflow is not an unsigned borrow flag. Overflow does not trap.",
    ),
    (
        IntegerMethod::OverflowingMul,
        "overflowing_mul",
        "Return (wrapped_product, overflowed), wrapping modulo 2^width at the receiver's signedness. The flag reports arithmetic overflow in the receiver's range, not an unsigned carry flag for signed receivers. Overflow does not trap.",
    ),
    (
        IntegerMethod::SaturatingAdd,
        "saturating_add",
        "Return the sum saturated to the receiver's minimum or maximum when its mathematical value is out of range. Arithmetic overflow does not trap.",
    ),
    (
        IntegerMethod::SaturatingSub,
        "saturating_sub",
        "Return the difference saturated to the receiver's minimum or maximum when its mathematical value is out of range. Unsigned subtraction saturates at zero. Arithmetic overflow does not trap.",
    ),
    (
        IntegerMethod::SaturatingMul,
        "saturating_mul",
        "Return the product saturated to the receiver's minimum or maximum when its mathematical value is out of range. Arithmetic overflow does not trap.",
    ),
    (
        IntegerMethod::WrappingAddSigned,
        "wrapping_add_signed",
        "Add a signed offset of the corresponding width to an unsigned receiver and return the unsigned result modulo 2^width. Overflow and underflow wrap instead of trapping. Available only on u8/i8, u16/i16, u32/i32 and u64/i64 receiver/offset pairs.",
    ),
    (
        IntegerMethod::RotateLeft,
        "rotate_left",
        "Rotate the receiver's fixed-width bit pattern left, moving high bits into low positions. The count is u32 and is reduced modulo the receiver's bit width; zero and multiples of the width leave the value unchanged. Signed results reinterpret the rotated bits at the same signedness. Unlike ordinary shifts, counts at or above the width do not trap.",
    ),
    (
        IntegerMethod::RotateRight,
        "rotate_right",
        "Rotate the receiver's fixed-width bit pattern right, moving low bits into high positions. The count is u32 and is reduced modulo the receiver's bit width; zero and multiples of the width leave the value unchanged. Signed results reinterpret the rotated bits at the same signedness. Unlike ordinary shifts, counts at or above the width do not trap.",
    ),
];

fn operations(
    receiver: BuiltinType,
) -> impl Iterator<
    Item = (
        IntegerMethod,
        IntegerMethodContract,
        &'static str,
        &'static str,
    ),
> {
    METHODS
        .into_iter()
        .filter_map(move |(operation, name, description)| {
            IntegerMethodContract::new(operation, receiver)
                .map(|contract| (operation, contract, name, description))
        })
}

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    for receiver in INTEGERS {
        let header = format!("impl {}", scalar_name(receiver));
        for (operation, contract, name, _) in operations(receiver) {
            bindings.push(Binding::method(
                header.clone(),
                name,
                PendingBinding::implementation_with_send(move |view| {
                    binding(view, operation, contract)
                }),
            ));
        }
    }
}

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    let option = enumeration(module, "Option")?;
    for receiver in INTEGERS {
        let receiver_name = scalar_name(receiver);
        let scalar = Type::scalar(receiver);
        let checked_result = option.apply([scalar.clone()])?;
        let overflowing_result = Type::tuple([scalar.clone(), Type::bool()])?;
        module.inherent(scalar.clone(), |methods| {
            for (operation, contract, name, description) in operations(receiver) {
                let rhs = Type::scalar(contract.rhs());
                let result = if operation.checked() {
                    checked_result.clone()
                } else if operation.overflowing() {
                    overflowing_result.clone()
                } else {
                    scalar.clone()
                };
                let rotating = matches!(
                    operation,
                    IntegerMethod::RotateLeft | IntegerMethod::RotateRight
                );
                let parameter = if rotating { "count" } else { "rhs" };
                let example = if rotating { "1u32" } else { "rhs" };
                let rhs_name = scalar_name(contract.rhs());
                let example_parameters = if rotating {
                    format!("value: {receiver_name}")
                } else {
                    format!("value: {receiver_name}, rhs: {rhs_name}")
                };
                let declaration = MethodDecl::instance(name)
                    .parameter(parameter, rhs)
                    .returns(result)
                    .documentation(format!(
                        "{description}\n\nOperands must match the declared types exactly; widths and signedness are not implicitly converted. The receiver and argument are evaluated once, left to right. This method does not change the checked-trap behavior of ordinary arithmetic operators. Runtime and allocation errors still propagate.\n\n# Examples\n\n```kgr\nfn example({example_parameters}) {{ val result = value.{name}({example}); }}\n```"
                    ));
                methods.define(declaration.implementation_with_send(move |view| {
                    binding(view, operation, contract)
                }))?;
            }
            Ok(())
        })?;
    }
    Ok(())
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
