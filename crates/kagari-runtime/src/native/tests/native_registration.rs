//! Registration contracts need no source compiler or standard-library fixtures.
use crate::{
    Runtime,
    error::reason::ErrorReason,
    native::{
        binding::{Codec, NativeBinding, NativeResult},
        builder::ModuleBuilder,
        catalog::DeclarationCatalog,
        context::NativeCall,
        declarations::{CallableRequirement, FunctionDecl, MethodDecl},
        module::NativeModule,
        payload::data::NativeData,
        storage::NativeStorage,
        types::{TraitRef, Type},
        views::ValueHandle,
    },
    value::view::ValueView,
};
use kagari_common::identity::{
    MAX_IDENTITY_PATH_BYTES, ModuleIdentityError, map::DefinitionContext,
    metadata::DefinitionMetadata,
};
use kagari_types::{declaration::module::ModuleDecl, scalar::BuiltinType};

fn count(_cx: &mut NativeCall<'_>) -> NativeResult<u64> {
    Ok(1)
}

fn answer<'call>(
    _cx: &mut NativeCall<'call>,
    _receiver: ValueHandle<'call>,
) -> NativeResult<ValueView<'call>> {
    Ok(ValueView::from(42i32))
}

#[derive(Debug, Clone, Copy)]
struct EmptyPayload;

// SAFETY: This zero-sized registration fixture contains no fields or graph edges.
unsafe impl NativeData for EmptyPayload {}

#[test]
fn oversized_host_module_path_is_a_registration_error() {
    let identity = format!("example::{}::b", "a".repeat(MAX_IDENTITY_PATH_BYTES));
    let Err(error) = ModuleBuilder::new(&identity, &DeclarationCatalog::default()) else {
        panic!("oversized module path accepted")
    };
    assert_eq!(
        error.reason(),
        &ErrorReason::MetadataConflict(ModuleIdentityError::PathByteLimit.to_string())
    );
}

#[test]
fn inferred_binding_preserves_signedness() {
    let mut module =
        ModuleBuilder::new("example::mismatch", &DeclarationCatalog::default()).unwrap();
    let function = module
        .define_function(FunctionDecl::new("count").returns(Type::i64()))
        .unwrap();
    let error = module.bind(function, count).unwrap_err();
    assert!(error.to_string().contains("codec"));
}

#[test]
fn explicit_binding_uses_the_same_signature_check() {
    let mut module =
        ModuleBuilder::new("example::explicit", &DeclarationCatalog::default()).unwrap();
    let function = module
        .define_function(FunctionDecl::new("count").returns(Type::u64()))
        .unwrap();
    let wrong = NativeBinding::new(vec![], Codec::Exact(Type::i64()), |_| {
        Ok(ValueView::from(0i64))
    });
    assert!(module.bind(function.clone(), wrong).is_err());
    let right = NativeBinding::new(vec![], Codec::Exact(Type::u64()), |_| {
        Ok(ValueView::from(0u64))
    });
    module.bind(function, right).unwrap();
    module.finish().unwrap();
}

#[test]
fn finalization_rejects_a_declaration_without_an_entry() {
    let mut module =
        ModuleBuilder::new("example::missing", &DeclarationCatalog::default()).unwrap();
    module
        .define_function(FunctionDecl::new("missing"))
        .unwrap();
    assert!(module.finish().unwrap_err().to_string().contains("missing"));
}

#[test]
fn scalar_conversion_rejects_opaque_storage_at_registration() {
    let mut module = ModuleBuilder::new("example::opaque", &DeclarationCatalog::default()).unwrap();
    let mut declaration = module.define_type("Opaque").unwrap();
    declaration
        .native_storage(NativeStorage::data::<EmptyPayload>())
        .unwrap();
    let opaque = declaration.finish().unwrap();
    let len = module
        .define_function(
            FunctionDecl::new("len")
                .parameter("values", opaque.apply([]).unwrap())
                .returns(Type::u64()),
        )
        .unwrap();
    assert!(
        module
            .bind(len.clone(), count)
            .unwrap_err()
            .to_string()
            .contains("codec")
    );
    module
        .bind(
            len,
            NativeBinding::new(vec![opaque.codec()], Codec::Exact(Type::u64()), |_| {
                Ok(ValueView::from(0u64))
            }),
        )
        .unwrap();
    module.finish().unwrap();
}

#[test]
fn registration_and_raw_catalog_reject_foreign_impls() {
    let mut api = ModuleBuilder::new("game::api", &DeclarationCatalog::default()).unwrap();
    let mut convert = api.define_trait("Convert").unwrap();
    convert.type_parameter("Input").unwrap();
    let convert = convert.finish().unwrap();
    let api = api.finish().unwrap();
    let register = |module: &mut ModuleBuilder| {
        module.implement(Type::i32(), |group| {
            group.trait_impl(convert.apply([Type::bool()])?, |_| Ok(()))
        })
    };
    let mut compat = ModuleBuilder::new("game::compat", &api.catalog()).unwrap();
    register(&mut compat).unwrap();
    let compat = compat.finish().unwrap();
    let mut plugin = ModuleBuilder::new("plugin", &api.catalog()).unwrap();
    assert!(
        register(&mut plugin)
            .unwrap_err()
            .to_string()
            .contains("must own the trait or an input type")
    );

    // A raw registration need not pass through the builder. Keep this header's
    // scoped trait identity and substitute only the implementation module.
    let context = DefinitionContext::new().unwrap();
    let mut forged = compat
        .to_declaration()
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    forged.identity = plugin.finish().unwrap().declaration().identity.clone();
    let definitions = forged.collect_definitions(&context).unwrap();
    let forged = DefinitionMetadata::checked(definitions, forged, &Default::default()).unwrap();
    let error =
        DeclarationCatalog::from_declarations([&api.to_declaration(), &forged]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("must own the trait or an input type"),
        "{error}"
    );
}

#[test]
fn implementation_must_supply_the_required_signature() {
    let mut module =
        ModuleBuilder::new("example::missing_trait", &DeclarationCatalog::default()).unwrap();
    let mut declaration = module.define_trait("Measure").unwrap();
    declaration
        .define_method(MethodDecl::instance("measure").returns(Type::u64()))
        .unwrap();
    let measure = declaration.finish().unwrap();
    let error = module
        .implement(Type::i32(), |implementation| {
            implementation.trait_impl(measure.apply([])?, |_| Ok(()))
        })
        .unwrap_err();
    assert!(error.to_string().contains("missing method"));
    // The entry matches the authored i64 result. Only the separate trait check
    // can reject it: manufacturing the impl declaration from Measure would hide it.
    let error = module
        .implement(Type::i32(), |group| {
            let receiver = group.receiver();
            group.trait_impl(measure.apply([])?, |methods| {
                methods.define_method(
                    FunctionDecl::new("measure")
                        .parameter("self", receiver)
                        .returns(Type::i64()),
                    NativeBinding::new([Codec::Value], Codec::Value, |_| {
                        Ok(ValueView::from(1_i64))
                    }),
                )
            })
        })
        .unwrap_err();
    assert!(error.to_string().contains("trait implementation differs"));
}

#[test]
fn generic_receiver_groups_emit_independent_impl_binders() {
    let mut module =
        ModuleBuilder::new("example::generic", &DeclarationCatalog::default()).unwrap();
    let mut declaration = module.define_type("Buffer").unwrap();
    declaration.type_parameter("T").unwrap();
    declaration
        .native_storage(NativeStorage::new(|_| Ok(EmptyPayload)))
        .unwrap();
    let buffer = declaration.finish().unwrap();
    let mut declaration = module.define_trait("Read").unwrap();
    let item = declaration.type_parameter("Item").unwrap();
    declaration
        .define_method(MethodDecl::instance("read").returns(item.ty()))
        .unwrap();
    let read = declaration.finish().unwrap();
    let mut declaration = module.define_trait("Write").unwrap();
    let item = declaration.type_parameter("Item").unwrap();
    let member = declaration
        .define_method(MethodDecl::instance("write").parameter("value", item.ty()))
        .unwrap();
    declaration
        .method(&member, |method| {
            let key = method.type_parameter("Key")?.ty();
            method.parameter("key", key)
        })
        .unwrap();
    let write = declaration.finish().unwrap();
    module
        .implement(buffer.clone(), |group| {
            let item = group.parameter("T")?.ty();
            group.receiver_codec(buffer.codec())?;
            group.trait_impl(read.apply([item.clone()])?, |methods| {
                methods.bind(
                    "read",
                    NativeBinding::new(vec![buffer.codec()], Codec::Value, |_| {
                        Ok(ValueView::from(1i32))
                    }),
                )
            })?;
            let receiver = group.receiver();
            group.trait_impl(write.apply([item.clone()])?, |methods| {
                methods.define_method_with(
                    FunctionDecl::new("write")
                        .parameter("self", receiver)
                        .parameter("value", item),
                    |method| {
                        let key = method.type_parameter("K")?.ty();
                        method.parameter("key", key)
                    },
                    NativeBinding::new(
                        vec![buffer.codec(), Codec::Value, Codec::Value],
                        Codec::Exact(Type::unit()),
                        |_| Ok(ValueView::unit()),
                    ),
                )
            })
        })
        .unwrap();
    let module = module.finish().unwrap();
    let declarations = module.declaration();
    let first = &declarations.implementations[0];
    let second = &declarations.implementations[1];
    assert_ne!(
        first.generic_params[0].owner,
        second.generic_params[0].owner
    );
    assert_eq!(
        first.methods[0].return_type,
        first.generic_params[0].as_type()
    );
    assert_eq!(
        second.methods[0].params[1].ty,
        second.generic_params[0].as_type()
    );
    let write_method = &second.methods[0];
    let method_id = ModuleDecl::method_id(
        second.generic_params[0].owner,
        "write",
        module.definitions(),
    )
    .unwrap();
    assert_eq!(write_method.generic_params[1].owner, method_id);
    assert_eq!(
        write_method.params[2].ty,
        write_method.generic_params[1].as_type()
    );
    module.install(&mut Runtime::default()).unwrap();
}

#[test]
fn full_markdown_survives_builder_completion_and_cross_module_inheritance() {
    let markdown = "Read a value.\n\n# Examples\n\n```kgr\nfn answer() -> i32 { 42 }\n```\n\n- Preserve **Markdown**.";
    let mut provider =
        ModuleBuilder::new("docs::provider", &DeclarationCatalog::default()).unwrap();
    provider.documentation("# Provider\n\nFull module overview.");
    let mut contract = provider.define_trait("Read").unwrap();
    contract.documentation("# Read\n\nTrait overview.");
    contract.associated_type("Item", []).unwrap();
    assert!(
        contract
            .associated_type_documentation("Missing", "invalid")
            .is_err()
    );
    contract
        .associated_type_documentation("Item", "The returned item.")
        .unwrap();
    let read = contract
        .define_method(
            MethodDecl::instance("read")
                .returns(Type::i32())
                .documentation(markdown),
        )
        .unwrap();
    let overridden = contract
        .define_method(
            MethodDecl::instance("other")
                .returns(Type::i32())
                .documentation(markdown),
        )
        .unwrap();
    let reference = contract.finish().unwrap();
    let provider = provider.finish().unwrap();
    let metadata = provider.to_declaration();
    let declared = metadata.records();
    assert_eq!(declared.documentation[&read.id()], markdown);
    assert_eq!(declared.documentation[&overridden.id()], markdown);
    assert_eq!(
        declared.module_documentation,
        "# Provider\n\nFull module overview."
    );

    let mut consumer = ModuleBuilder::new("docs::consumer", &provider.catalog()).unwrap();
    let mut ty = consumer.define_type("Value").unwrap();
    ty.documentation("# Value\n\nShared payload.");
    ty.native_storage(NativeStorage::new(|_| Ok(EmptyPayload)))
        .unwrap();
    let value = ty.finish().unwrap();
    consumer
        .implement(value, |group| {
            group.trait_impl(reference.apply([])?, |methods| {
                methods.associated_type("Item", Type::i32())?;
                methods.documentation("other", "Implementation-specific **override**.")?;
                assert!(methods.documentation("missing", "invalid").is_err());
                for method in ["read", "other"] {
                    methods.bind(method, answer)?;
                }
                Ok(())
            })?;
            group.inherent_impl(|methods| {
                let method = methods.define_method(
                    MethodDecl::instance("own")
                        .returns(Type::i32())
                        .documentation(markdown),
                )?;
                methods.bind(method, answer)
            })
        })
        .unwrap();
    let metadata = consumer.finish().unwrap().to_declaration();
    let declared = metadata.records();
    let definitions = metadata.definitions();
    assert!(
        declared
            .documentation
            .values()
            .any(|text| text == "# Value\n\nShared payload.")
    );
    assert_eq!(
        declared.documentation[&ModuleDecl::method_id(
            declared.implementation_id(0, definitions).unwrap(),
            "read",
            definitions
        )
        .unwrap()],
        markdown
    );
    assert_eq!(
        declared.documentation[&ModuleDecl::method_id(
            declared.implementation_id(0, definitions).unwrap(),
            "other",
            definitions
        )
        .unwrap()],
        "Implementation-specific **override**."
    );
    assert_eq!(
        declared.documentation[&ModuleDecl::method_id(
            declared.implementation_id(1, definitions).unwrap(),
            "own",
            definitions
        )
        .unwrap()],
        markdown
    );
}

#[test]
fn scoped_type_inputs_preserve_snapshots_and_compare_complete_identity() {
    let mut first = ModuleBuilder::new("scope::one", &DeclarationCatalog::default()).unwrap();
    let first_type = first.define_enum("Item").unwrap().finish().unwrap();
    let retained = first_type.definitions().clone();
    let later = first.define_enum("Later").unwrap().finish().unwrap();
    assert!(Type::from_semantic(later.apply([]).unwrap().abi().clone(), &retained).is_err());

    let mut equivalent = ModuleBuilder::new("scope::one", &DeclarationCatalog::default()).unwrap();
    let equivalent_type = equivalent.define_enum("Item").unwrap().finish().unwrap();
    assert!(
        Type::from_semantic(
            first_type.apply([]).unwrap().abi().clone(),
            equivalent_type.definitions()
        )
        .is_err()
    );

    let mut foreign = ModuleBuilder::new("scope::other", &DeclarationCatalog::default()).unwrap();
    let foreign_type = foreign.define_enum("Item").unwrap().finish().unwrap();
    let first = first.finish().unwrap();
    let foreign = foreign.finish().unwrap();
    let providers = DeclarationCatalog::from_modules(&[&first, &foreign]).unwrap();
    let mut consumer = ModuleBuilder::new("scope::consumer", &providers).unwrap();
    let pair = Type::tuple([
        first_type.apply([]).unwrap(),
        equivalent_type.apply([]).unwrap(),
    ])
    .unwrap();
    let exact =
        Type::tuple([first_type.apply([]).unwrap(), first_type.apply([]).unwrap()]).unwrap();
    let different = Type::tuple([
        first_type.apply([]).unwrap(),
        foreign_type.apply([]).unwrap(),
    ])
    .unwrap();
    let function = consumer
        .define_function(FunctionDecl::new("consume").parameter("pair", pair))
        .unwrap();
    assert!(
        consumer
            .bind(
                function.clone(),
                NativeBinding::new(
                    vec![Codec::Exact(different)],
                    Codec::Exact(Type::unit()),
                    |_| Ok(ValueView::unit())
                )
            )
            .is_err()
    );
    consumer
        .bind(
            function,
            NativeBinding::new(
                vec![Codec::Exact(exact)],
                Codec::Exact(Type::unit()),
                |_| Ok(ValueView::unit()),
            ),
        )
        .unwrap();
    let consumer = consumer.finish().unwrap();
    let mut runtime = Runtime::default();
    first.install(&mut runtime).unwrap();
    consumer.install(&mut runtime).unwrap();
}

// The selected-call contract needs a provider trait, not a source compiler or the
// full standard library. Its ordinary required method supplies no implementation.
fn hash_provider() -> (NativeModule, TraitRef) {
    let mut provider =
        ModuleBuilder::new("contracts::hash", &DeclarationCatalog::default()).unwrap();
    let mut hash = provider.define_trait("Hash").unwrap();
    hash.define_method(MethodDecl::instance("hash").returns(Type::u64()))
        .unwrap();
    let hash = hash.finish().unwrap();
    (provider.finish().unwrap(), hash)
}

#[test]
fn selected_callbacks_require_proven_declared_bounds() {
    let (provider, hash) = hash_provider();
    for declare_bound in [false, true] {
        let mut module =
            ModuleBuilder::new("example::selected_bounds", &provider.catalog()).unwrap();
        let function = module
            .define_function(FunctionDecl::new("inspect"))
            .unwrap();
        module
            .function(&function, |function| {
                let item = function.type_parameter("T")?.ty();
                function.parameter("value", item.clone())?;
                if declare_bound {
                    function.bound(item.clone(), hash.apply([])?)?;
                }
                function.requires(CallableRequirement::method(item, hash.method("hash")?)?)?;
                Ok(())
            })
            .unwrap();
        module
            .bind(
                function,
                NativeBinding::new(vec![Codec::Value], Codec::Value, |_| Ok(ValueView::unit())),
            )
            .unwrap();
        assert_eq!(module.finish().is_ok(), declare_bound);
    }
}

#[test]
fn generic_default_is_derived_from_the_method_contract() {
    let (provider, hash) = hash_provider();
    let mut module = ModuleBuilder::new("example::defaults", &provider.catalog()).unwrap();
    let mut declaration = module.define_trait("Echo").unwrap();
    let item = declaration.type_parameter("T").unwrap().ty();
    let method = declaration
        .define_method(MethodDecl::instance("echo"))
        .unwrap();
    declaration
        .method(&method, |method| {
            let key = method.type_parameter("K")?.ty();
            method.parameter("item", item)?;
            method.parameter("key", key.clone())?;
            method.returns(key.clone())?;
            method.bound(key.clone(), hash.apply([])?)?;
            method.requires(CallableRequirement::method(key, hash.method("hash")?)?)?;
            Ok(())
        })
        .unwrap();
    declaration
        .bind(
            method,
            NativeBinding::new(
                vec![Codec::Value, Codec::Value, Codec::Value],
                Codec::Value,
                |cx| cx.argument(2),
            ),
        )
        .unwrap();
    let echo = declaration.finish().unwrap();
    module
        .implement(Type::i32(), |group| {
            group.trait_impl(echo.apply([Type::scalar(BuiltinType::String)])?, |_| Ok(()))
        })
        .unwrap();
    let module = module.finish().unwrap();
    let declarations = module.declaration();
    let template = &declarations.functions[0];
    assert_eq!(template.generic_params.len(), 3);
    assert_eq!(template.params[0].ty, template.generic_params[0].as_type());
    assert_eq!(template.params[1].ty, template.generic_params[1].as_type());
    assert_eq!(template.return_type, template.generic_params[2].as_type());
    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    module.install(&mut runtime).unwrap();
}

#[test]
fn native_default_rejects_unproven_operations_and_incompatible_codecs() {
    let (provider, hash) = hash_provider();
    for declare_bound in [false, true] {
        let mut module =
            ModuleBuilder::new("example::default_bounds", &provider.catalog()).unwrap();
        let mut declaration = module.define_trait("Inspect").unwrap();
        let method = declaration
            .define_method(MethodDecl::instance("inspect"))
            .unwrap();
        declaration
            .method(&method, |method| {
                let key = method.type_parameter("K")?.ty();
                method.parameter("key", key.clone())?;
                if declare_bound {
                    method.bound(key.clone(), hash.apply([])?)?;
                }
                method.requires(CallableRequirement::method(key, hash.method("hash")?)?)?;
                Ok(())
            })
            .unwrap();
        declaration
            .bind(
                method.clone(),
                NativeBinding::new(vec![Codec::Value, Codec::Value], Codec::Value, |_| {
                    Ok(ValueView::unit())
                }),
            )
            .unwrap();
        assert!(
            declaration
                .bind(
                    method,
                    NativeBinding::new(vec![Codec::Value, Codec::Value], Codec::Value, |_| Ok(
                        ValueView::unit()
                    ),)
                )
                .is_err()
        );
        declaration.finish().unwrap();
        assert_eq!(module.finish().is_ok(), declare_bound);
    }
    let mut module = ModuleBuilder::new("example::default_codec", &provider.catalog()).unwrap();
    let mut declaration = module.define_trait("Count").unwrap();
    let method = declaration
        .define_method(MethodDecl::instance("count").returns(Type::u64()))
        .unwrap();
    declaration
        .bind(
            method,
            NativeBinding::new(vec![Codec::Value], Codec::Exact(Type::i32()), |_| {
                Ok(ValueView::from(0i32))
            }),
        )
        .unwrap();
    assert!(
        declaration
            .finish()
            .unwrap_err()
            .to_string()
            .contains("codec")
    );
}
