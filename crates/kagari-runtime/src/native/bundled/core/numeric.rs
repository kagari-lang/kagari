//! Scalar construction keeps independent declaration targets for shared Rust bodies.
pub(super) mod aggregation;
pub(super) mod conversion;
mod float;
mod integer;
mod power;
use crate::native::{
    bundled::{Binding, CompactBinding, NativeModule},
    reduction::Reduction,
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

pub(crate) fn register(bindings: &mut NativeModule) {
    integer::register(bindings);
    power::register(bindings);
    float::register(bindings);

    for receiver in [BuiltinType::Unit].into_iter().chain(SCALARS) {
        bindings.bind(Binding::method(
            format!("impl Default for {}", scalar_name(receiver)),
            "default",
            CompactBinding::scalars([], receiver, |[]| Ok(0)),
        ));
    }
    for (source, target) in checked_conversions() {
        bindings.bind(Binding::method(
            format!(
                "impl TryFrom<{}> for {}",
                scalar_name(source),
                scalar_name(target)
            ),
            "try_from",
            conversion::try_from_compact(source, target),
        ));
    }
    for target in SCALARS {
        let name = scalar_name(target);
        bindings.bind(Binding::method(
            format!("impl FromStr for {name}"),
            "from_str",
            conversion::from_str_compact(target),
        ));
        if target.number_type().is_some() {
            for (contract, method, product) in [("Sum", "sum", false), ("Product", "product", true)]
            {
                bindings.bind(
                    Binding::method(
                        format!("impl {contract}<{name}> for {name}"),
                        method,
                        Reduction {
                            item: target,
                            product,
                        },
                    )
                    .with_requirements(aggregation::requirements),
                );
            }
        }
    }
}
