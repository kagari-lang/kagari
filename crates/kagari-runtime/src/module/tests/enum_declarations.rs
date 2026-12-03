use crate::{
    Runtime,
    error::RuntimeError,
    native::{
        binding::{Codec, NativeBinding},
        builder::ModuleBuilder,
        catalog::DeclarationCatalog,
        declarations::FunctionDecl,
        types::{Type, TypeRef},
    },
    value::view::ValueView,
};
use kagari_common::identity::{DefinitionKind, map::DefinitionContext};
use kagari_types::{
    declaration::TypeDefKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::collections::BTreeMap;

fn event(module: &mut ModuleBuilder) -> TypeRef {
    module.documentation("# Events\n\nApplication events with typed payloads.");
    let mut event = module.define_enum("Event").unwrap();
    event.documentation("# Event\n\nCarries application data.\n\n```kgr\nEvent::Closed\n```");
    let item = event.type_parameter("T").unwrap();
    let data = event.variant("Data", [item.ty(), Type::i32()]).unwrap();
    event
        .variant_documentation(&data, "Contains data and an integer sequence number.")
        .unwrap();
    event.variant("Closed", []).unwrap();
    event
        .variant("Nested", [event.self_type().unwrap()])
        .unwrap();
    event.finish().unwrap()
}

#[test]
fn native_enum_authoring_uses_nominal_types_without_storage_or_frontend() {
    let mut module =
        ModuleBuilder::new("application::events", &DeclarationCatalog::default()).unwrap();
    let event = event(&mut module);
    assert!(matches!(
        event.apply([Type::i32()]).unwrap().abi(),
        Ty::Enum(_)
    ));
    assert!(event.apply([]).is_err());
    assert!(event.apply([Type::i32(), Type::i32()]).is_err());
    assert!(event.variant("Absent").is_err());
    let mut empty = module.define_enum("Empty").unwrap();
    empty.documentation("An uninhabited application type.");
    let empty = empty.finish().unwrap();
    assert!(empty.variant("Anything").is_err());
    let module = module.finish().unwrap();
    let [definition, empty] = module.declaration().types.as_slice() else {
        panic!("two registered enums");
    };
    assert_eq!(definition.kind, TypeDefKind::Enum);
    assert_eq!(empty.kind, TypeDefKind::Enum);
    assert!(empty.variants.is_empty());
    let [data, closed, nested] = definition.variants.as_slice() else {
        panic!("three Event variants");
    };
    let item = Ty::Parameter {
        owner: event.id(),
        position: 0,
    };
    assert_eq!(data.payload, [item.clone(), Ty::Builtin(BuiltinType::I32)]);
    assert!(closed.payload.is_empty());
    assert_eq!(
        nested.payload,
        [Ty::Enum(NominalTy {
            declaration: event.id(),
            arguments: vec![item],
            associated_types: BTreeMap::new(),
        })]
    );
    module.install(&mut Runtime::default()).unwrap();
}

#[test]
fn failed_enum_completion_does_not_publish_types_or_docs() {
    let mut module =
        ModuleBuilder::new("application::events", &DeclarationCatalog::default()).unwrap();
    let mut invalid = module.define_enum("Event").unwrap();
    let parameter = invalid.type_parameter("T").unwrap();
    invalid.variant("bad::name", [parameter.ty()]).unwrap();
    invalid.documentation("Must never be published.");
    assert!(invalid.finish().is_err());
    let event = event(&mut module);
    let mut duplicate = module.define_enum("Event").unwrap();
    duplicate.documentation("Must not overwrite the first enum.");
    assert!(duplicate.finish().is_err());
    let mut other = module.define_enum("Other").unwrap();
    assert!(
        other
            .variant_documentation(&event.variant("Data").unwrap(), "Foreign")
            .is_err()
    );
    other.variant("Unit", []).unwrap();
    assert!(other.variant("Unit", []).is_err());
    other.finish().unwrap();
    let declaration = module.finish().unwrap().to_declaration();
    assert_eq!(declaration.records().types.len(), 2);
    assert!(declaration.records().documentation[&event.id()].contains("Carries application data"));
}

#[test]
fn enum_payloads_reject_foreign_binders_and_undeclared_or_malformed_applications() {
    let mut module =
        ModuleBuilder::new("application::events", &DeclarationCatalog::default()).unwrap();
    let event = event(&mut module);
    let foreign_parameter = Type::from_semantic(
        Ty::Parameter {
            owner: event.id(),
            position: 0,
        },
        event.definitions(),
    )
    .unwrap();
    let mut foreign = module.define_enum("Foreign").unwrap();
    foreign.variant("Data", [foreign_parameter]).unwrap();
    assert!(foreign.finish().is_err());

    for arguments in [vec![], vec![Ty::Builtin(BuiltinType::I32); 2]] {
        let mut invalid =
            ModuleBuilder::new("application::invalid", &DeclarationCatalog::default()).unwrap();
        let mut holder = invalid.define_enum("Holder").unwrap();
        holder
            .variant(
                "Data",
                [Type::from_semantic(
                    Ty::Enum(NominalTy {
                        declaration: event.id(),
                        arguments,
                        associated_types: BTreeMap::new(),
                    }),
                    event.definitions(),
                )
                .unwrap()],
            )
            .unwrap();
        holder.finish().unwrap();
        assert!(invalid.finish().is_err());
    }
    let declaration = module.finish().unwrap().to_declaration();
    let providers = DeclarationCatalog::from_declarations([&declaration]).unwrap();
    let mut invalid = ModuleBuilder::new("application::arity", &providers).unwrap();
    let mut holder = invalid.define_enum("Holder").unwrap();
    holder
        .variant(
            "Data",
            [Type::from_semantic(
                Ty::Enum(NominalTy {
                    declaration: event.id(),
                    arguments: vec![],
                    associated_types: BTreeMap::new(),
                }),
                event.definitions(),
            )
            .unwrap()],
        )
        .unwrap();
    holder.finish().unwrap();
    assert_eq!(
        invalid.finish().unwrap_err(),
        RuntimeError::metadata_conflict("application::arity: type applications: InvalidContract")
    );
}

#[test]
fn enum_payload_dependencies_are_checked_at_atomic_installation() {
    let mut provider =
        ModuleBuilder::new("application::events", &DeclarationCatalog::default()).unwrap();
    let event = event(&mut provider);
    let provider = provider.finish().unwrap();
    let providers = DeclarationCatalog::from_modules(&[&provider]).unwrap();
    let mut consumer = ModuleBuilder::new("application::consumer", &providers).unwrap();
    let mut holder = consumer.define_enum("Holder").unwrap();
    holder
        .variant("Data", [event.apply([Type::i32()]).unwrap()])
        .unwrap();
    holder.finish().unwrap();
    let consumer = consumer.finish().unwrap();
    let mut runtime = Runtime::default();
    assert!(consumer.install(&mut runtime).is_err());
    provider.install(&mut runtime).unwrap();
    consumer.install(&mut runtime).unwrap();
}

#[test]
fn declared_native_enum_signatures_reject_missing_provider_contracts() {
    let mut module =
        ModuleBuilder::new("application::events", &DeclarationCatalog::default()).unwrap();
    let event = event(&mut module);
    let mut ty = event.apply([Type::i32()]).unwrap().abi().clone();
    let Ty::Enum(nominal) = &mut ty else {
        panic!("nominal enum");
    };
    let context = DefinitionContext::new().unwrap();
    let name = event
        .definitions()
        .resolve(nominal.declaration)
        .unwrap()
        .to_name();
    let missing = name
        .parent()
        .unwrap()
        .child(DefinitionKind::Enum, "Missing", 0)
        .unwrap();
    nominal.declaration = context.intern(&missing).unwrap();
    let function = module
        .define_function(FunctionDecl::new("missing").parameter(
            "value",
            Type::from_semantic(ty, &context.snapshot()).unwrap(),
        ))
        .unwrap();
    module
        .bind(
            function,
            NativeBinding::new(vec![Codec::Value], Codec::Value, |_| Ok(ValueView::unit())),
        )
        .unwrap();
    let error = module.finish().unwrap_err();
    assert_eq!(
        error,
        RuntimeError::metadata_conflict("application::events: type applications: InvalidContract")
    );
}
