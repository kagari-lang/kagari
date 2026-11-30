//! Enum callbacks used by authored emission and independent Runtime registration.
use kagari_runtime::{
    native::{
        binding::{Codec, NativeBinding, NativeResult},
        types::{Type, TypeRef},
    },
    value::view::ValueView,
};

#[cfg(test)]
use kagari_runtime::native::{
    builder::ModuleBuilder, catalog::DeclarationCatalog, declarations::FunctionDecl,
    module::NativeModule,
};

pub const CONSTRUCTORS: &[&str] = &[
    "make",
    "wrong_payload",
    "wrong_count",
    "foreign_variant",
    "closed",
];
pub const READERS: &[&str] = &[
    "sequence",
    "wrong_field",
    "wrong_variant",
    "is_data",
    "roundtrip",
];

#[cfg(test)]
pub fn module() -> NativeResult<NativeModule> {
    let mut module = ModuleBuilder::new("external::enums", &DeclarationCatalog::default())?;
    let mut event = module.define_enum("Event")?;
    event.documentation("A Native provider's managed enum.");
    let item = event.type_parameter("T")?;
    event.variant("Data", [item.ty(), Type::i32()])?;
    event.variant("Closed", [])?;
    let event = event.finish()?;
    let mut other = module.define_enum("Other")?;
    other.variant("Data", [Type::i32()])?;
    let other = other.finish()?;
    module.define_enum("Empty")?.finish()?;

    for &name in CONSTRUCTORS {
        let function = module.define_function(FunctionDecl::new(name))?;
        module.function(&function, |function| {
            let item = function.type_parameter("T")?.ty();
            function.parameter("value", item.clone())?;
            function.parameter("sequence", Type::i32())?;
            function.returns(event.apply([item])?)?;
            Ok(())
        })?;
        module.bind(function, construct(name, &event, &other)?)?;
    }
    for &name in READERS {
        let function = module.define_function(FunctionDecl::new(name))?;
        module.function(&function, |function| {
            let item = function.type_parameter("T")?.ty();
            let applied = event.apply([item])?;
            function.parameter("event", applied.clone())?;
            function.returns(match name {
                "roundtrip" => applied,
                "is_data" => Type::bool(),
                _ => Type::i32(),
            })?;
            Ok(())
        })?;
        module.bind(function, read(name, &event)?)?;
    }
    module.finish()
}

pub fn construct(
    name: &'static str,
    event: &TypeRef,
    other: &TypeRef,
) -> NativeResult<NativeBinding> {
    let data = event.variant("Data")?;
    let closed = event.variant("Closed")?;
    let foreign = other.variant("Data")?;
    Ok(NativeBinding::new(
        [Codec::Value, Codec::Exact(Type::i32())],
        event.codec(),
        move |call| {
            let applied = call.result_type_argument()?;
            let (variant, fields) = match name {
                "wrong_payload" => (&data, vec![call.argument(0)?, ValueView::from(true)]),
                "wrong_count" => (&data, vec![call.argument(0)?]),
                "foreign_variant" => (&foreign, vec![call.argument(0)?]),
                "closed" => (&closed, vec![]),
                _ => (&data, vec![call.argument(0)?, call.argument(1)?]),
            };
            call.allocate_enum(&applied, variant, &fields)
        },
    ))
}

pub fn read(name: &'static str, event: &TypeRef) -> NativeResult<NativeBinding> {
    let data = event.variant("Data")?;
    let closed = event.variant("Closed")?;
    Ok(NativeBinding::new(
        [event.codec()],
        Codec::Value,
        move |call| {
            call.collect_garbage()?;
            match name {
                "is_data" => call.enum_argument_is(0, &data).map(ValueView::from),
                "roundtrip" => call.argument(0),
                "wrong_variant" => call.enum_argument_field(0, &closed, 0),
                "wrong_field" => call.enum_argument_field(0, &data, 2),
                _ => call.enum_argument_field(0, &data, 1),
            }
        },
    ))
}
