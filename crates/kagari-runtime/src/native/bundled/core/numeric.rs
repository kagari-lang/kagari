//! Scalar construction keeps independent declaration targets for shared Rust bodies.
pub(super) mod aggregation;
pub(super) mod conversion;
mod float;
mod integer;
use crate::native::bundled::{Binding, CompactBinding};
use crate::native::{
    assembly::authoring::PendingBinding,
    binding::{Codec, NativeBinding},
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

fn default_value<T: NativeScalar + Copy + Send + Sync>(value: T) -> (BuiltinType, NativeBinding) {
    let ty = T::abi_type();
    let binding = NativeBinding::new(vec![], Codec::Exact(Type::scalar(ty)), move |_| {
        Ok(value.encode())
    });
    (ty, binding)
}

fn defaults() -> [(BuiltinType, NativeBinding); 12] {
    [
        default_value(()),
        default_value(false),
        default_value(0_i8),
        default_value(0_i16),
        default_value(0_i32),
        default_value(0_i64),
        default_value(0_u8),
        default_value(0_u16),
        default_value(0_u32),
        default_value(0_u64),
        default_value(0_f32),
        default_value(0_f64),
    ]
}

fn scalar_name(ty: BuiltinType) -> &'static str {
    builtin_type_spec(ty).expect("numeric scalar spelling").name
}

fn checked_conversions() -> impl Iterator<Item = (BuiltinType, BuiltinType)> {
    SCALARS.into_iter().flat_map(|source| {
        SCALARS.into_iter().filter_map(move |target| {
            checked_conversion_fallible(source, target).map(|_| (source, target))
        })
    })
}

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    integer::source_bindings(bindings);
    float::source_bindings(bindings);

    for (receiver, binding) in defaults() {
        bindings.push(
            Binding::method(
                format!("impl Default for {}", scalar_name(receiver)),
                "default",
                PendingBinding::implementation_send(binding),
            )
            .with_compact(CompactBinding::scalars([], receiver, |[]| Ok(0))),
        );
    }
    for (source, target) in checked_conversions() {
        bindings.push(
            Binding::method(
                format!(
                    "impl TryFrom<{}> for {}",
                    scalar_name(source),
                    scalar_name(target)
                ),
                "try_from",
                conversion::try_from_binding(),
            )
            .with_compact(conversion::try_from_compact(source, target)),
        );
    }
    for target in SCALARS {
        let name = scalar_name(target);
        bindings.push(
            Binding::method(
                format!("impl FromStr for {name}"),
                "from_str",
                conversion::from_str_binding(),
            )
            .with_compact(conversion::from_str_compact(target)),
        );
        if target.number_type().is_some() {
            for (contract, method, callback, product) in aggregation::OPERATIONS {
                bindings.push(
                    Binding::method(
                        format!("impl {contract}<{name}> for {name}"),
                        method,
                        aggregation::pending(callback),
                    )
                    .with_requirements(aggregation::requirements)
                    .with_compact(CompactBinding::reduction(target, product)),
                );
            }
        }
    }
}
