//! Scalar construction keeps independent declaration targets for shared Rust bodies.
pub(super) mod aggregation;
mod binding;
pub(super) mod conversion;
mod float;
mod integer;
mod math;
use crate::{
    foundation::{
        default_impl, enumeration, enumerations::value::Entry, interface, override_entry,
    },
    source::Binding,
};
use kagari_runtime::native::{
    assembly::{
        authoring::PendingBinding,
        draft::{ModuleDraft, TraitImplementation},
    },
    binding::{Codec, NativeBinding, NativeResult},
    scalar::NativeScalar,
    types::Type,
};
use kagari_types::{
    conversion::checked_conversion_fallible, scalar::BuiltinType, surface::builtin_type_spec,
};

const SCALARS: [BuiltinType; 11] = [
    BuiltinType::Bool,
    BuiltinType::I8,
    BuiltinType::I16,
    BuiltinType::I32,
    BuiltinType::I64,
    BuiltinType::U8,
    BuiltinType::U16,
    BuiltinType::U32,
    BuiltinType::U64,
    BuiltinType::F32,
    BuiltinType::F64,
];

fn default_value<T: NativeScalar + Copy + Send + Sync>(
    value: T,
    description: &'static str,
) -> (BuiltinType, NativeBinding, &'static str) {
    let ty = T::abi_type();
    let binding = NativeBinding::new(vec![], Codec::Exact(Type::scalar(ty)), move |_| {
        Ok(value.encode())
    });
    (ty, binding, description)
}

fn defaults() -> [(BuiltinType, NativeBinding, &'static str); 12] {
    [
        default_value((), "Return the Unit value ()."),
        default_value(false, "Return false."),
        default_value(0_i8, "Return zero of type i8."),
        default_value(0_i16, "Return zero of type i16."),
        default_value(0_i32, "Return zero of type i32."),
        default_value(0_i64, "Return zero of type i64."),
        default_value(0_u8, "Return zero of type u8."),
        default_value(0_u16, "Return zero of type u16."),
        default_value(0_u32, "Return zero of type u32."),
        default_value(0_u64, "Return zero of type u64."),
        default_value(0_f32, "Return positive zero of type f32."),
        default_value(0_f64, "Return positive zero of type f64."),
    ]
}

fn scalar_name(ty: BuiltinType) -> &'static str {
    builtin_type_spec(ty).expect("numeric scalar spelling").name
}

fn checked_conversions() -> impl Iterator<Item = (BuiltinType, BuiltinType, bool)> {
    SCALARS.into_iter().flat_map(|source| {
        SCALARS.into_iter().filter_map(move |target| {
            checked_conversion_fallible(source, target).map(|can_fail| (source, target, can_fail))
        })
    })
}

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    integer::source_bindings(bindings);
    float::source_bindings(bindings);
    math::source_bindings(bindings);

    for (receiver, binding, _) in defaults() {
        bindings.push(Binding::method(
            format!("impl Default for {}", scalar_name(receiver)),
            "default",
            PendingBinding::implementation_send(binding),
        ));
    }
    for (source, target, _) in checked_conversions() {
        bindings.push(Binding::method(
            format!(
                "impl TryFrom<{}> for {}",
                scalar_name(source),
                scalar_name(target)
            ),
            "try_from",
            conversion::try_from_binding(),
        ));
    }
    for target in SCALARS {
        let name = scalar_name(target);
        bindings.push(Binding::method(
            format!("impl FromStr for {name}"),
            "from_str",
            conversion::from_str_binding(),
        ));
        if target.number_type().is_some() {
            for (contract, method, callback) in aggregation::OPERATIONS {
                bindings.push(
                    Binding::method(
                        format!("impl {contract}<{name}> for {name}"),
                        method,
                        aggregation::pending(callback),
                    )
                    .with_requirements(aggregation::requirements),
                );
            }
        }
    }
}

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    integer::declare(module)?;
    float::declare(module)?;
    math::declare(module)?;
    for (receiver, binding, description) in defaults() {
        default_impl(module, Type::scalar(receiver), binding, description)?;
    }
    let conversion = interface(module, "TryFrom", 1)?;
    let error = module.reference_associated_type(&conversion, "Error", 0)?;
    let fallible = enumeration(module, "TryFromIntError")?.apply([])?;
    let never = Type::scalar(BuiltinType::Never);
    for (source, target, can_fail) in checked_conversions() {
        let applied = error.bind(
            conversion.apply([Type::scalar(source)])?,
            if can_fail {
                fallible.clone()
            } else {
                never.clone()
            },
        )?;
        let entry = override_entry(
            module,
            &conversion,
            "try_from",
            0,
            conversion::try_from_binding(),
        )?.documentation("Convert a scalar to the target type, returning TryFromIntError::OutOfRange when the value is not representable.");
        module.trait_implementation_with(0, |_| {
            Ok(TraitImplementation {
                receiver: Type::scalar(target),
                interface: applied,
                bounds: vec![],
                bindings: vec![],
            }
            .with_overrides([entry]))
        })?;
    }
    let parse = interface(module, "FromStr", 0)?;
    let parse_error = module.reference_associated_type(&parse, "Err", 0)?;
    let parse_error_type = enumeration(module, "ParseError")?.apply([])?;
    for target in SCALARS {
        let applied = parse_error.bind(parse.apply([])?, parse_error_type.clone())?;
        let entry = override_entry(
            module,
            &parse,
            "from_str",
            0,
            conversion::from_str_binding(),
        )?;
        module.trait_implementation_with(0, |_| {
            Ok(TraitImplementation {
                receiver: Type::scalar(target),
                interface: applied,
                bounds: vec![],
                bindings: vec![],
            }
            .with_overrides([entry]))
        })?;
        if target.number_type().is_some() {
            for (contract, method, callback) in aggregation::OPERATIONS {
                aggregate(module, target, contract, method, callback)?;
            }
        }
    }
    Ok(())
}

fn aggregate(
    module: &mut ModuleDraft<'_>,
    target: BuiltinType,
    contract: &str,
    method: &str,
    callback: Entry,
) -> NativeResult<()> {
    let aggregate = interface(module, contract, 1)?;
    let source = module
        .reference_method(&aggregate, method, 1)?
        .parameter(0)?;
    let item = Type::scalar(target);
    let iterable = interface(module, "Iterable", 0)?;
    let iterable_item = module.reference_associated_type(&iterable, "Item", 0)?;
    let iterable_cursor = module.reference_associated_type(&iterable, "Iter", 0)?;
    let iter = module.reference_method(&iterable, "iter", 0)?;
    let iterable = iterable_item.bind(iterable.apply([])?, item.clone())?;
    let cursor = iterable_cursor.projection(source.clone(), iterable.clone(), [])?;
    let iterator = interface(module, "Iterator", 0)?;
    let iterator_item = module.reference_associated_type(&iterator, "Item", 0)?;
    let next = module.reference_method(&iterator, "next", 0)?;
    let iterator = iterator_item.bind(iterator.apply([])?, item.clone())?;
    let entry = override_entry(
        module,
        &aggregate,
        method,
        1,
        aggregation::pending(callback),
    )?
    .requires(iter.requirement(source, iterable, [])?)
    .requires(next.requirement(cursor, iterator, [])?);
    module.trait_implementation_with(0, |_| {
        Ok(TraitImplementation {
            receiver: item.clone(),
            interface: aggregate.apply([item])?,
            bounds: vec![],
            bindings: vec![],
        }
        .with_overrides([entry]))
    })
}

pub(super) const MODULE_DOCS: (&str, &str) = (
    "Numeric parsing, aggregation, explicit fixed-width integer policies and width-matched float utilities and math. Ordinary arithmetic remains checked and traps on overflow; integer methods explicitly select wrapping, checked Option, overflowing tuple or saturating results. Rotations use u32 counts modulo the receiver's width. Float utilities include classification, rounding, correctly rounded square root and exact bit reinterpretation; invalid clamp bounds trap. Extended trigonometric, exponential, logarithmic and power methods return ordinary numeric exceptional results, use radians for angles and have unspecified precision with no universal ULP bound or cross-platform or repeated-result bit-identity guarantee. Parsing and conversion failures use the declared Result error.",
    "fn parse(text: String) -> Result<i32, core::num::ParseError> { i32::from_str(text) }",
);
