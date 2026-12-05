//! Propagation callbacks used by authored emission and independent Runtime registration.
#[cfg(test)]
use kagari_runtime::native::{
    binding::NativeResult, builder::ModuleBuilder, catalog::DeclarationCatalog,
    module::NativeModule, types::Type,
};
use kagari_runtime::{
    error::RuntimeError,
    native::{
        binding::{Codec, NativeBinding},
        types::VariantRef,
    },
};
#[cfg(test)]
use kagari_stdlib::namespaces;
#[cfg(test)]
use kagari_types::{language::Protocol, scalar::BuiltinType};

#[cfg(test)]
pub fn module(catalog: &DeclarationCatalog) -> NativeResult<NativeModule> {
    let mut module = ModuleBuilder::new("external::try_carrier", catalog)?;
    let option = catalog.named_type(&namespaces::type_owner("Option"), "Option")?;
    let flow = catalog.named_type(&namespaces::type_owner("ControlFlow"), "ControlFlow")?;
    let residual = option.apply([Type::scalar(BuiltinType::Never)])?;
    let mut carrier = module.define_enum("Carrier")?;
    carrier.documentation("An application-owned propagation carrier with traced payloads.");
    let item = carrier.type_parameter("T")?;
    let data = carrier.variant("Data", [item.ty()])?;
    let stop = carrier.variant("Stop", [])?;
    carrier.variant_documentation(&data, "Continue with one application item.")?;
    carrier.variant_documentation(&stop, "Return without an item.")?;
    let carrier = carrier.finish()?;
    module.implement(carrier.clone(), |implementation| {
        let item = implementation.parameter("T")?.ty();
        implementation.trait_impl(
            catalog
                .trait_reference(&Protocol::FromResidual.definition())?
                .apply([residual.clone()])?,
            |methods| {
                methods.bind(
                    "from_residual",
                    from_residual(stop.clone(), option.variant("None")?),
                )
            },
        )?;
        implementation.trait_impl(
            catalog
                .trait_reference(&Protocol::Try.definition())?
                .apply([])?,
            |methods| {
                methods.associated_type("Output", item)?;
                methods.associated_type("Residual", residual.clone())?;
                methods.bind("from_output", from_output(data.clone()))?;
                methods.documentation(
                    "branch",
                    "Inspect the installed carrier once; preserve its traced item.",
                )?;
                methods.bind(
                    "branch",
                    branch(
                        data,
                        stop,
                        option.variant("None")?,
                        flow.variant("Continue")?,
                        flow.variant("Break")?,
                    ),
                )
            },
        )
    })?;
    module.finish()
}

pub fn from_residual(stop: VariantRef, none: VariantRef) -> NativeBinding {
    NativeBinding::new([Codec::Value], Codec::Value, move |cx| {
        if !cx.enum_argument_is(0, &none)? {
            return Err(RuntimeError::module_validation("uninhabited residual"));
        }
        cx.allocate_enum(&cx.result_type_argument()?, &stop, &[])
    })
}

pub fn from_output(data: VariantRef) -> NativeBinding {
    NativeBinding::new([Codec::Value], Codec::Value, move |cx| {
        let value = cx.argument(0)?;
        cx.allocate_enum(&cx.result_type_argument()?, &data, &[value])
    })
}

pub fn branch(
    data: VariantRef,
    stop: VariantRef,
    none: VariantRef,
    continued: VariantRef,
    stopped: VariantRef,
) -> NativeBinding {
    NativeBinding::new([Codec::Value], Codec::Value, move |cx| {
        let result = cx.result_type_argument()?;
        cx.collect_garbage()?;
        if cx.enum_argument_is(0, &data)? {
            let value = cx.enum_argument_field(0, &data, 0)?;
            return cx.allocate_enum(&result, &continued, &[value]);
        }
        if !cx.enum_argument_is(0, &stop)? {
            return Err(RuntimeError::module_validation("carrier member"));
        }
        let applied_residual = cx.type_parameter(&result, 0)?;
        let residual = cx.allocate_enum(&applied_residual, &none, &[])?;
        // The Native local source protects the intermediate until publication.
        cx.allocate_enum(&result, &stopped, &[residual])
    })
}
