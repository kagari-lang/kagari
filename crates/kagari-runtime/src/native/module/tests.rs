use crate::{
    Runtime,
    error::{RuntimeError, RuntimeErrorKind},
    host::{
        HostCallContext, HostError, HostObjectId, HostPathAdapter, HostSchemaEpoch,
        PreparedHostPathWrite,
    },
    metadata::{TypeKind, TypeRegistration},
    native::{
        binding::{Codec, NativeBinding},
        builder::ModuleBuilder,
        catalog::{DeclarationCatalog, import::CatalogImports},
        declarations::{FunctionDecl, MethodDecl},
        host,
        installation::NativeInstallation,
        module::NativeModule,
        storage::NativeStorage,
        types::Type,
    },
    value::view::ValueView,
};
use kagari_common::identity::{DefinitionKind, metadata::DefinitionMetadata};
use kagari_types::{
    declaration::path::{HostPathDeclaration, HostPathSegmentDeclaration},
    declaration::{
        FieldDef, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostFieldPolicy, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy, PathAccess,
        },
    },
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};
use std::slice;

crate::native_data! { struct CatalogOnlyPayload {} }

fn assert_catalog_eq(left: &DeclarationCatalog, right: &DeclarationCatalog) {
    let mut imports = CatalogImports::new(left.types.context().clone());
    let right = imports.import(right).unwrap();
    assert_eq!(left.types, right.types);
    assert_eq!(left.traits, right.traits);
    assert_eq!(left.declarations, right.declarations);
    assert_eq!(left.implementations, right.implementations);
    assert_eq!(left.paths, right.paths);
}

#[test]
fn binding_specific_foreign_dependencies_do_not_leak_to_other_bindings() {
    let providers = DeclarationCatalog::default();
    let mut provider = ModuleBuilder::new("test::provider", &providers).unwrap();
    let mut remote = provider.define_trait("Remote").unwrap();
    remote.define_method(MethodDecl::instance("read")).unwrap();
    let remote = remote.finish().unwrap();
    let provider = provider.finish().unwrap();
    let mut consumer = ModuleBuilder::new("test::consumer", &providers)
        .unwrap()
        .with_modules(&[&provider])
        .unwrap();
    let inspect = consumer
        .define_function(
            FunctionDecl::new("inspect").parameter("value", remote.apply([]).unwrap().ty()),
        )
        .unwrap();
    consumer
        .bind(
            inspect,
            NativeBinding::new(vec![Codec::Value], Codec::Value, |_| Ok(ValueView::unit())),
        )
        .unwrap();
    let local = consumer
        .define_function(FunctionDecl::new("local"))
        .unwrap();
    consumer
        .bind(
            local,
            NativeBinding::new(vec![], Codec::Value, |_| Ok(ValueView::unit())),
        )
        .unwrap();
    let module = consumer.finish().unwrap();
    for registration in module.bindings.iter() {
        let declarations = &registration.declarations;
        let module_declaration = module.declaration();
        let declaration = &declarations[0];
        let definitions = registration.required_catalog.definitions();
        let name = definitions
            .resolve(declaration.declaration)
            .unwrap()
            .last()
            .unwrap()
            .name;
        assert_eq!(
            registration.required_catalog.traits.len(),
            usize::from(name == "inspect")
        );
        let fresh = module
            .catalog
            .dependency_closure(
                module.owned.traits.ids(),
                declarations,
                [module_declaration],
            )
            .unwrap();
        assert_catalog_eq(&registration.required_catalog, &fresh.catalog);
    }
    let mut runtime = Runtime::default();
    let before = runtime.native_entries.catalog.clone();
    assert!(module.install(&mut runtime).is_err());
    assert!(NativeInstallation::prepare(slice::from_ref(&module)).is_err());
    assert_catalog_eq(&runtime.native_entries.catalog, &before);
    provider.install(&mut runtime).unwrap();
    module.install(&mut runtime).unwrap();
}

fn application(names: &[&str]) -> NativeModule {
    let mut module =
        ModuleBuilder::new("test::application", &DeclarationCatalog::default()).unwrap();
    for name in names {
        let function = module
            .define_function(FunctionDecl::new(*name).returns(Type::i32()))
            .unwrap();
        module
            .bind(
                function,
                NativeBinding::new(vec![], Codec::Exact(Type::i32()), |_| {
                    Ok(ValueView::from(42i32))
                }),
            )
            .unwrap();
    }
    module.finish().unwrap()
}

#[test]
fn shared_registrations_keep_installation_and_failure_state_runtime_local() {
    let module = application(&["value"]);
    let installation = NativeInstallation::prepare(slice::from_ref(&module)).unwrap();
    let mut first = installation.runtime(Default::default());
    let mut second = installation.runtime(Default::default());
    let local = first
        .types
        .register(TypeRegistration::new("runtime-config", TypeKind::Primitive))
        .unwrap();
    let before = first.native_entries.catalog.clone();
    assert!(
        application(&["added", "value"])
            .install(&mut first)
            .is_err()
    );
    assert_catalog_eq(&first.native_entries.catalog, &before);
    assert!(first.types.get(local).is_some());
    // A failed batch must not retain its earlier successful entry.
    application(&["added"]).install(&mut first).unwrap();
    assert!(first.types.get(local).is_some());
    assert!(second.types.get_by_name("runtime-config").is_none());
    assert!(module.install(&mut second).is_err());
    assert!(!second.native_entries.catalog.declarations.ids().any(|id| {
        second
            .native_entries
            .catalog
            .definitions()
            .resolve(id)
            .unwrap()
            .last()
            .is_some_and(|segment| segment.name == "added")
    }));
    assert_eq!(first.gc_stats().root_registrations, 0);
    assert_eq!(second.gc_stats().root_registrations, 0);
}

#[test]
fn independently_scoped_catalogs_match_complete_contracts_after_import() {
    let first = application(&["value"]);
    let second = application(&["value"]);
    let first_id = first.declaration().functions[0].implementation.clone();
    let second_id = second.declaration().functions[0].implementation.clone();
    assert_ne!(first_id, second_id);
    let expected = first.to_declaration();
    let merged = DeclarationCatalog::from_modules(&[&first, &second]).unwrap();
    assert_eq!(merged.declarations.len(), 1);
    assert!(first.catalog().satisfied_by(&merged).unwrap());
    assert!(second.catalog().satisfied_by(&merged).unwrap());
    let retained = merged.declarations.values().next().unwrap().clone();
    let expected = expected
        .import_into(merged.types.context(), &Default::default())
        .unwrap();
    let expected_scoped = expected
        .records()
        .native_declarations(expected.definitions())
        .unwrap()
        .remove(0);
    assert_eq!(retained, expected_scoped);
    drop(first);
    drop(second);
    assert_eq!(
        merged.declarations.values().next().unwrap(),
        &expected_scoped
    );
    let mut incompatible = expected.into_records();
    incompatible.functions[0].return_type = Type::bool().abi().clone();
    let incompatible =
        DeclarationCatalog::declared([&incompatible], merged.types.context()).unwrap();
    assert!(!incompatible.satisfied_by(&merged).unwrap());
    let mut rejected = merged.clone();
    assert!(rejected.merge(&incompatible).is_err());
    assert_catalog_eq(&rejected, &merged);
}

#[test]
fn independently_scoped_providers_cannot_reuse_a_type_namespace_name() {
    let providers = DeclarationCatalog::default();
    let struct_provider = || {
        let mut module = ModuleBuilder::new("test::namespace", &providers).unwrap();
        module.declaration.types.push(TypeDef {
            name: "Token".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        });
        module.finish().unwrap()
    };
    let host_provider = |name| {
        let mut module = ModuleBuilder::new("test::namespace", &providers).unwrap();
        let mut ty = module.define_type(name).unwrap();
        ty.external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: PathAccess::ReadOnly,
        })
        .unwrap();
        ty.finish().unwrap();
        module.finish().unwrap()
    };
    let structure = struct_provider();
    let matching_structure = struct_provider();
    let host = host_provider("Token");
    let other_host = host_provider("Handle");
    let owner = &structure.declaration().identity;

    let catalog =
        DeclarationCatalog::from_modules(&[&structure, &matching_structure, &other_host]).unwrap();
    assert_eq!(catalog.types.len(), 2);
    for (name, kind) in [
        ("Token", DefinitionKind::Struct),
        ("Handle", DefinitionKind::HostType),
    ] {
        let ty = catalog.named_type(owner, name).unwrap();
        let definition = ty.definitions().resolve(ty.id()).unwrap();
        assert_eq!(definition.last().unwrap().kind, kind);
    }

    let mut trait_provider = ModuleBuilder::new("test::namespace", &providers).unwrap();
    trait_provider
        .define_trait("Token")
        .unwrap()
        .finish()
        .unwrap();
    let interface = trait_provider.finish().unwrap();
    let mut runtime = Runtime::default();
    let before = runtime.native_entries.catalog.clone();
    let expected = RuntimeError::metadata_conflict(
        "conflicting type namespace declarations for test::namespace::Token",
    );
    for conflicting in [&host, &interface] {
        assert_eq!(
            DeclarationCatalog::from_modules(&[&structure, conflicting]).unwrap_err(),
            expected
        );
        assert_eq!(
            NativeModule::install_all(&[conflicting.clone(), structure.clone()], &mut runtime)
                .unwrap_err(),
            expected
        );
        assert_catalog_eq(&runtime.native_entries.catalog, &before);
        assert!(!runtime.native_entries.catalog.contains_module(owner));
        let types = runtime.types();
        assert!(types.get_by_name("test::namespace::Token").is_none());
    }

    NativeModule::install_all(&[structure, other_host], &mut runtime).unwrap();
    assert_catalog_eq(&runtime.native_entries.catalog, &catalog);
    assert!(
        runtime
            .types()
            .get_by_name("test::namespace::Handle")
            .is_some()
    );
}

#[test]
fn registration_scope_survives_catalog_growth_and_module_drop() {
    let module = application(&["value"]);
    let registration = module.bindings[0].clone();
    let expected = registration.declarations.clone();
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    drop(module);
    application(&["added", "later"])
        .install(&mut runtime)
        .unwrap();
    assert_eq!(registration.declarations, expected);
    let installed = &runtime.native_entries.catalog;
    let expected = DefinitionMetadata::checked(
        registration.required_catalog.definitions(),
        expected,
        &Default::default(),
    )
    .unwrap()
    .import_into(installed.types.context(), &Default::default())
    .unwrap();
    assert!(
        installed
            .declarations
            .values()
            .any(|record| record == &expected.records()[0])
    );
    let declarations = registration.required_catalog.definitions();
    assert!(
        runtime
            .native_entries
            .catalog
            .definitions()
            .resolve(registration.declarations[0].declaration)
            .is_err()
    );
    assert!(
        declarations
            .resolve(registration.declarations[0].declaration)
            .is_ok()
    );
}

#[test]
fn external_authoring_uses_common_type_and_member_binding_policies() {
    fn callback<'call>(
        _: &mut HostCallContext<'call>,
        _: &[ValueView<'call>],
    ) -> Result<ValueView<'call>, HostError> {
        Ok(ValueView::from(0i32))
    }

    let policy = |passing| HostCallPolicy {
        passing: vec![passing],
        effects: Default::default(),
    };
    let mut module = ModuleBuilder::new("example::roots", &Default::default()).unwrap();
    let field = DefinitionMetadata::checked(
        module.declarations().definitions(),
        FieldDef {
            name: "hp".into(),
            ty: Ty::Builtin(BuiltinType::I32),
            visibility: Visibility::Public,
            mutable: true,
            host_policy: Some(HostFieldPolicy {
                readable: true,
                path_access: PathAccess::ReadWrite,
            }),
        },
        &Default::default(),
    )
    .unwrap();
    let mut player = module.define_type("Player").unwrap();
    player
        .external(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: PathAccess::ReadWrite,
        })
        .unwrap();
    assert!(player.type_parameter("T").is_err());
    assert!(
        player
            .native_storage(NativeStorage::data::<CatalogOnlyPayload>())
            .is_err()
    );
    player.field(field).unwrap();
    let player = player.finish().unwrap();
    let receiver = player.apply([]).unwrap();
    let definition = player.id();
    assert!(matches!(receiver.abi(), Ty::Host(_)));
    let mut interface = module.define_trait("HasHp").unwrap();
    interface
        .define_method(MethodDecl::instance("hp").returns(Type::i32()))
        .unwrap();
    let interface = interface.finish().unwrap();
    module
        .implement(player, |group| {
            group.inherent_impl(|methods| {
                let method = methods.define_method(
                    MethodDecl::instance("heal")
                        .host_policy(policy(HostPassingStyle::UniqueBorrow))
                        .returns(Type::i32()),
                )?;
                methods.bind(
                    method,
                    host::callback(policy(HostPassingStyle::UniqueBorrow), callback),
                )
            })?;
            group.trait_impl(interface.apply([])?, |methods| {
                methods.host_policy("hp", policy(HostPassingStyle::SharedBorrow))?;
                assert!(
                    methods
                        .bind(
                            "hp",
                            NativeBinding::new(
                                vec![Codec::Value],
                                Codec::Exact(Type::i32()),
                                |_| Ok(ValueView::from(0i32))
                            )
                        )
                        .is_err()
                );
                methods.bind(
                    "hp",
                    host::callback(policy(HostPassingStyle::SharedBorrow), callback),
                )?;
                assert!(
                    methods
                        .host_policy("hp", policy(HostPassingStyle::UniqueBorrow))
                        .is_err()
                );
                Ok(())
            })
        })
        .unwrap();
    let definitions = module.declarations().definitions();
    let owners = module.providers.receiver_owners(None).unwrap();
    module
        .declaration
        .validate(
            &|receiver| owners.owner(receiver, &definitions),
            &definitions,
        )
        .unwrap();
    let catalog = DeclarationCatalog::declared([&module.declaration], module.context()).unwrap();
    catalog
        .check_implementations([&module.declaration])
        .unwrap();
    catalog.validate_callable_contracts().unwrap();
    for declaration in catalog.declarations.values() {
        assert_eq!(declaration.function.params[0].ty, *receiver.abi());
        assert!(declaration.function.host_policy.is_some());
    }
    let field = definitions
        .lookup_child(definition, DefinitionKind::Field, "hp", 0)
        .unwrap();
    let path = module
        .define_path(
            DefinitionMetadata::checked(
                definitions,
                HostPathDeclaration {
                    root: definition,
                    segments: vec![HostPathSegmentDeclaration::Field(field)],
                    access: PathAccess::ReadWrite,
                    schema_epoch: 2,
                },
                &Default::default(),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(
        module
            .bind_path(
                &path,
                HostPathAdapter::new().with_read(|_, _| Ok(ValueView::from(0i32)))
            )
            .is_err()
    );
    module
        .bind_path(
            &path,
            HostPathAdapter::new()
                .with_read(|_, _| Ok(ValueView::from(0i32)))
                .with_prepare_write(|_, _, _| Ok(PreparedHostPathWrite::new(|| {}))),
        )
        .unwrap();
    let module = module.finish().unwrap();
    let installation = NativeInstallation::prepare(slice::from_ref(&module)).unwrap();
    let mut first = installation.runtime(Default::default());
    let mut second = installation.runtime(Default::default());
    let ty = first
        .types()
        .get_by_name("example::roots::Player")
        .unwrap()
        .id;
    let root = first
        .register_host_root(HostObjectId(9), ty, HostSchemaEpoch::new(2))
        .unwrap();
    assert!(second.host().root(HostObjectId(9)).is_none());
    assert_eq!(first.host().path_descriptors().count(), 1);
    assert_eq!(second.host().path_descriptors().count(), 1);
    let local = second
        .register_host_root(root.object_id(), ty, root.schema_epoch())
        .unwrap();
    assert_eq!(
        second.retire_host_root(root).unwrap_err().kind(),
        RuntimeErrorKind::TypedPathValidation
    );
    assert_eq!(second.host().root(root.object_id()), Some(local));
    assert!(!second.host_borrows.permits_root_retention(root));
    assert!(second.host_borrows.permits_root_retention(local));
    assert!(first.host().matches_root(root));
    let mut conflicting = Runtime::default();
    conflicting
        .types
        .register(TypeRegistration::new(
            "example::roots::Player",
            TypeKind::Primitive,
        ))
        .unwrap();
    let before = conflicting.native_entries.catalog.clone();
    assert!(module.install(&mut conflicting).is_err());
    assert_catalog_eq(&conflicting.native_entries.catalog, &before);
    assert_eq!(conflicting.host().path_descriptors().count(), 0);
    assert!(
        conflicting
            .types
            .get_by_name("example::roots::HasHp")
            .is_none()
    );
}
