use crate::{
    declaration_export::ModuleDecl,
    engine::source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
};
use kagari_common::identity::metadata::DefinitionMetadata;
use kagari_runtime::{
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding},
        types::Type,
    },
    value::view::ValueView,
};

pub(super) fn bindings(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    for name in [
        "make",
        "wrong_payload",
        "wrong_count",
        "foreign_variant",
        "closed",
    ] {
        let owner = declaration.identity().clone();
        bind(
            &mut bindings,
            name,
            PendingBinding::implementation_with(move |preparation| {
                let catalog = preparation.catalog();
                let event = catalog.named_type(&owner, "Event")?;
                let data = event.variant("Data")?;
                let closed = event.variant("Closed")?;
                let foreign = catalog.named_type(&owner, "Other")?.variant("Data")?;
                Ok(NativeBinding::new(
                    [Codec::Value, Codec::Exact(Type::i32())],
                    event.codec(),
                    move |call| {
                        let applied = call.result_type_argument()?;
                        let (variant, fields) = match name {
                            "wrong_payload" => {
                                (&data, vec![call.argument(0)?, ValueView::from(true)])
                            }
                            "wrong_count" => (&data, vec![call.argument(0)?]),
                            "foreign_variant" => (&foreign, vec![call.argument(0)?]),
                            "closed" => (&closed, vec![]),
                            _ => (&data, vec![call.argument(0)?, call.argument(1)?]),
                        };
                        call.allocate_enum(&applied, variant, &fields)
                    },
                ))
            }),
        );
    }
    for name in [
        "sequence",
        "wrong_field",
        "wrong_variant",
        "is_data",
        "roundtrip",
    ] {
        let owner = declaration.identity().clone();
        bind(
            &mut bindings,
            name,
            PendingBinding::implementation_with(move |preparation| {
                let event = preparation.catalog().named_type(&owner, "Event")?;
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
            }),
        );
    }
    bindings
}

fn bind(bindings: &mut NativeBindings<'_>, name: &str, pending: PendingBinding) {
    bindings
        .bind_contract(
            NativeTarget::Function { name },
            |signature, _| {
                Ok(DefinitionMetadata::checked(
                    signature.definitions().clone(),
                    NativeCallableContract::default(),
                    &Default::default(),
                )
                .unwrap())
            },
            pending,
        )
        .unwrap();
}
