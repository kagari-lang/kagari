use super::DeclarationCatalog;
use crate::{
    Runtime,
    interpreter_tests::common::{compile_test_bytecode, round_trip_bytecode},
    module::VerifiedProgram,
    native::{
        assembly::{ModuleDefinition, ModuleSetBuilder},
        binding::{Codec, NativeBinding},
        builder::ModuleBuilder,
        declarations::FunctionDecl,
        module::NativeModule,
        types::Type,
    },
    test_support::native::program::{ProgramFixture, free_function_program},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{
    module::BytecodeModule,
    program::{ModuleRef, verified::VerifiedBytecodeProgram},
};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_to_mir},
};
use kagari_core_image as core_image;
use kagari_core_source::include_foundation;
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
        module::ModuleDecl,
        names::ExportName,
    },
    exec_types::{PublicItem, TraitContract, type_contract},
    exports::{ExportNamespace, TypeExport},
};
use kagari_sema::analysis::AnalysisDatabase;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    language::{Protocol, binding, constructors::NativeTypeConstructor},
    names::NameNamespace,
    range::RangeKind,
    ty::TyKind,
};
use std::{slice, sync::Arc};

fn compiled(text: &str) -> VerifiedBytecodeProgram {
    let decoded = round_trip_bytecode(compile_test_bytecode(text));
    VerifiedBytecodeProgram::new(decoded, &Default::default()).unwrap()
}

fn path(owner: &ModuleIdentity, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(owner.clone())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

#[test]
fn verified_public_owners_support_pre_engine_authoring_and_importer_scoped_admission() {
    let program = compiled(include_str!(
        "../../../tests/fixtures/native/authored-contracts.kgr"
    ));
    let owner = &program.program().modules[program.program().root.index()].identity;
    let catalog = DeclarationCatalog::default()
        .with_verified_modules(&program, [owner])
        .unwrap();
    let signal = path(owner, DefinitionKind::Enum, "Signal");
    let read = path(owner, DefinitionKind::Trait, "Read");
    let ty = catalog.type_reference(&signal).unwrap();
    assert!(ty.apply([]).is_err());
    let applied = ty.apply([Type::i32()]).unwrap();
    let variant = ty.variant("Value").unwrap();
    let value = signal.child(DefinitionKind::Variant, "Value", 0).unwrap();
    assert_eq!(variant.id(), value);
    let interface = catalog.trait_reference(&read).unwrap();
    let method = interface.method("read").unwrap();
    assert_eq!(method.id().parent().cloned(), Some(interface.id()));
    interface
        .apply([])
        .unwrap()
        .associated("Item", applied)
        .unwrap();
    assert!(
        catalog
            .type_reference(&path(owner, DefinitionKind::Enum, "Hidden"))
            .is_err()
    );

    let mut set = ModuleSetBuilder::new(&catalog).unwrap();
    assert!(
        set.add(ModuleDefinition::new(owner.clone(), |_| Ok(())))
            .unwrap_err()
            .to_string()
            .contains("duplicate or external module owner")
    );
    let facade = ModuleIdentity::single_file("facade");
    let envelope = path(owner, DefinitionKind::Struct, "Envelope");
    let exported_trait = read.clone();
    let unused = envelope.clone();
    set.add(ModuleDefinition::new(facade.clone(), move |module| {
        let record = module.reference_type(envelope.module(), "Envelope")?;
        let applied = record.apply([Type::i32()])?;
        assert!(matches!((applied.abi()).kind(), TyKind::Struct(ty)
            if ty.declaration == envelope
                && ty.arguments.as_slice() == slice::from_ref(Type::i32().abi())));
        module.export_declaration(
            ExportName::new(NameNamespace::Type, "Read"),
            &exported_trait,
        )?;
        module.export_declaration(ExportName::new(NameNamespace::Value, "Value"), &value)
    }))
    .unwrap();
    let assembly = set.finish().unwrap();
    let snapshot = assembly.declarations();
    assert_eq!(snapshot.modules().len(), 1);
    assert_eq!(snapshot.modules()[0].identity, facade);
    assert_eq!(
        snapshot.catalog().authored_origin(owner),
        Some(program.product_identity())
    );
    let modules = assembly.into_modules().unwrap();
    let requirements = modules[0].catalog().authored_contracts();
    assert!(!requirements.contains_module(owner));
    assert!(requirements.type_reference(&signal).is_ok());
    assert!(requirements.trait_reference(&read).is_ok());
    assert!(requirements.type_reference(&unused).is_err());
    assert!(requirements.satisfied_by(&catalog).unwrap());
    assert!(
        !requirements
            .satisfied_by(&DeclarationCatalog::default())
            .unwrap()
    );
    let seed = DeclarationCatalog::from_modules(&[&modules[0]]).unwrap();
    assert!(seed.contains_module(owner));
    assert!(seed.type_reference(&unused).is_ok());
    assert_eq!(
        seed.authored_origin(owner),
        Some(program.product_identity())
    );
    let mut later = ModuleBuilder::new("later", &seed).unwrap();
    let inspect = later
        .define_function(
            FunctionDecl::new("inspect").parameter(
                "value",
                seed.type_reference(&signal)
                    .unwrap()
                    .apply([Type::i32()])
                    .unwrap(),
            ),
        )
        .unwrap();
    later
        .bind(
            inspect,
            NativeBinding::new(vec![Codec::Value], Codec::Value, |_| {
                panic!("linking does not call Rust")
            }),
        )
        .unwrap();
    let later = later.finish().unwrap();
    assert!(
        later
            .required_source_trait_contract(&read)
            .unwrap_err()
            .to_string()
            .contains("not a mandatory source trait")
    );
    let mut runtime = Runtime::default();
    modules[0].install(&mut runtime).unwrap();
    assert!(!runtime.native_entries.catalog.contains_module(owner));
    assert!(
        runtime
            .native_entries
            .catalog
            .type_reference(&signal)
            .is_err()
    );
    assert!(
        runtime
            .native_entries
            .catalog
            .trait_reference(&read)
            .is_err()
    );
    assert!(runtime.native_entries.owned_traits.is_empty());
    for (case, diagnostic) in [
        (Product::Sibling, "requires reachable authored owner"),
        (
            Product::ExtraDefault,
            "requires the exact public authored trait",
        ),
        (
            Product::ChangedPayload,
            "requires the exact public authored type",
        ),
        (
            Product::PrivateTrait,
            "requires the exact public authored trait",
        ),
    ] {
        let product = admission_product(&program, &facade, case, None);
        let error = runtime
            .load_verified_program("facade", product)
            .unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(runtime.modules().loaded_count(), 0);
    }
    // The private ABI is a valid additional linked requirement, but not a public provider.
    let mut unregistered = Runtime::default();
    ModuleBuilder::from_declaration(
        ModuleDecl::new(facade.clone()),
        &Default::default(),
        Default::default(),
    )
    .unwrap()
    .finish()
    .unwrap()
    .install(&mut unregistered)
    .unwrap();
    unregistered
        .load_verified_program(
            "inferred",
            admission_product(&program, &facade, Product::PrivateTrait, None),
        )
        .unwrap();
    // An explicit pin without an impl, export, binding or call has the same obligation.
    let mut pin_only = ModuleBuilder::from_declaration(
        ModuleDecl::new(facade.clone()),
        &catalog,
        Default::default(),
    )
    .unwrap();
    pin_only.reference_trait(&read).unwrap();
    assert!(pin_only.reference_trait(&read).is_err());
    let pin_only = pin_only.finish().unwrap();
    assert_eq!(
        pin_only.required_source_traits().iter().collect::<Vec<_>>(),
        [&read]
    );
    let expected = pin_only.required_source_trait_contract(&read).unwrap();
    assert_eq!(expected, interface.contract.as_ref().clone());
    let mut pinned_runtime = Runtime::default();
    pin_only.install(&mut pinned_runtime).unwrap();
    let omitted = admission_product(&program, &facade, Product::Omitted, None);
    let error = pinned_runtime
        .load_verified_program("pin-only", omitted)
        .unwrap_err();
    assert!(
        error.to_string().contains("source trait references differ"),
        "{error}"
    );
    let valid = admission_product(&program, &facade, Product::Matching, None);
    pinned_runtime
        .load_verified_program("pin-only", valid.clone())
        .unwrap();
    runtime.load_verified_program("facade", valid).unwrap();

    let product = admission_product(&program, &facade, Product::Matching, Some(&later));
    let mut runtime = Runtime::default();
    modules[0].install(&mut runtime).unwrap();
    let error = runtime
        .load_verified_program("later", product.clone())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("native declaration is not installed"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    later.install(&mut runtime).unwrap();
    runtime.load_verified_program("later", product).unwrap();

    let mut twin = ModuleDecl::new(owner.clone());
    twin.types.push(ty.declaration.as_ref().clone());
    twin.traits.push(interface.contract.as_ref().clone());
    let twin = twin;
    let native = DeclarationCatalog::from_declarations([&twin]).unwrap();
    let twin_module =
        ModuleBuilder::from_declaration(twin, &Default::default(), Default::default())
            .unwrap()
            .finish()
            .unwrap();
    for (first, collision) in [(&modules[0], &twin_module), (&twin_module, &modules[0])] {
        let mut runtime = Runtime::default();
        first.install(&mut runtime).unwrap();
        let error = collision.install(&mut runtime).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("conflicting verified/native module origin"),
            "{error}"
        );
    }
    assert!(
        !requirements.satisfied_by(&native).unwrap(),
        "ABI-identical native owner is not authored evidence"
    );
    assert!(
        !native.satisfied_by(&catalog).unwrap(),
        "authored evidence cannot stand in for native ownership"
    );
    assert!(
        native
            .with_verified_modules(&program, [owner])
            .unwrap_err()
            .to_string()
            .contains("conflicting verified/native module origin")
    );

    let other = compiled(include_str!(
        "../../../tests/fixtures/execution/interface-methods.kgr"
    ));
    let mut runtime = Runtime::default();
    modules[0].install(&mut runtime).unwrap();
    runtime
        .load_verified_program("no-importer", VerifiedProgram::from_bytecode(other.clone()))
        .unwrap();
    assert!(
        catalog
            .with_verified_modules(&other, [owner])
            .unwrap_err()
            .to_string()
            .contains("conflicting verified/native module origin")
    );
}

#[test]
fn bundled_string_reexport_requires_reachable_public_source() {
    let cancel = Default::default();
    let catalog = DeclarationCatalog::default()
        .with_builtin_core(&cancel)
        .unwrap();
    let string = NativeTypeConstructor::String.declaration();
    let facade = ModuleIdentity::new("review", ["exports"]).unwrap();
    let mut declaration = ModuleDecl::new(facade.clone());
    declaration
        .exports
        .insert(ExportName::new(NameNamespace::Type, "Text"), string.clone());
    let module = ModuleBuilder::from_declaration(declaration, &catalog, Default::default())
        .unwrap()
        .finish()
        .unwrap();
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();

    let image = core_image::verified().unwrap();
    let owner = image
        .program
        .program()
        .modules
        .iter()
        .find(|module| &module.identity == string.module())
        .unwrap();
    let ty = type_contract(&owner.identity, &owner.public_items, &string).unwrap();
    let root = ModuleIdentity::single_file("root");
    let product = |reachable| {
        let mut input = ProgramFixture {
            root: ModuleRef::new(0),
            modules: vec![
                BytecodeModule {
                    identity: root.clone(),
                    dependencies: vec![ModuleRef::new(1), ModuleRef::new(2)],
                    ..Default::default()
                },
                BytecodeModule {
                    identity: facade.clone(),
                    ..Default::default()
                },
                BytecodeModule {
                    identity: owner.identity.clone(),
                    public_items: vec![PublicItem::Type(ty.clone())],
                    ..Default::default()
                },
            ],
            exports: Default::default(),
        };
        if reachable {
            input.modules[1].dependencies.push(ModuleRef::new(2));
            input.exports.namespaces.insert(
                root.clone(),
                ExportNamespace {
                    modules: [("exports".into(), facade.clone())].into(),
                    ..Default::default()
                },
            );
            input.exports.namespaces.insert(
                facade.clone(),
                ExportNamespace {
                    types: [("Text".into(), TypeExport::Declaration(string.clone()))].into(),
                    ..Default::default()
                },
            );
        }
        VerifiedProgram::from_bytecode(
            VerifiedBytecodeProgram::new(input.build(), &cancel).unwrap(),
        )
    };
    // An otherwise valid product may reach String through a sibling, not the importer.
    let error = runtime
        .load_verified_program("facade", product(false))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires the exact public authored contract"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    runtime
        .load_verified_program("facade", product(true))
        .unwrap();
}

enum Product {
    Matching,
    Omitted,
    ChangedPayload,
    ExtraDefault,
    PrivateTrait,
    Sibling,
}

fn admission_product(
    source: &VerifiedBytecodeProgram,
    facade: &ModuleIdentity,
    case: Product,
    later: Option<&NativeModule>,
) -> VerifiedProgram {
    let original = &source.program().modules[source.program().root.index()];
    let public = original.public_items.clone();
    let mut owner = BytecodeModule {
        identity: original.identity.clone(),
        public_items: public,
        ..Default::default()
    };
    // The seed retains Envelope for future authors; this product owes neither importer that ABI.
    owner.public_items.retain(|item| item.name() != "Envelope");
    match case {
        Product::ChangedPayload => {
            let ty = owner
                .public_items
                .iter_mut()
                .find_map(|item| match item {
                    PublicItem::Type(ty) if ty.name == "Signal" => Some(ty),
                    _ => None,
                })
                .unwrap();
            ty.variants[0].payload[0] = Type::bool().abi().clone();
        }
        Product::ExtraDefault => {
            let read = owner
                .public_items
                .iter_mut()
                .find_map(|item| match item {
                    PublicItem::Trait(abi) if abi.name == "Read" => Some(abi),
                    _ => None,
                })
                .unwrap();
            let mut extra = read.methods[0].clone();
            extra.signature.name = "extra".into();
            extra.implementation = CallableImplementation::Script;
            read.methods.push(extra);
        }
        Product::PrivateTrait => {
            let index = owner
                .public_items
                .iter()
                .position(|item| matches!(item, PublicItem::Trait(tr) if tr.name == "Read"))
                .unwrap();
            let PublicItem::Trait(abi) = owner.public_items.remove(index) else {
                unreachable!()
            };
            let declaration = path(&owner.identity, DefinitionKind::Trait, "Read").clone();
            owner
                .trait_contracts
                .push(TraitContract { declaration, abi });
        }
        _ => {}
    }
    let inferred = if matches!(case, Product::PrivateTrait) {
        owner.trait_contracts.clone()
    } else if matches!(case, Product::Omitted | Product::Sibling) {
        vec![]
    } else {
        owner
            .public_items
            .iter()
            .filter_map(|item| match item {
                PublicItem::Trait(abi) => Some(TraitContract {
                    declaration: path(&owner.identity, DefinitionKind::Trait, &abi.name).clone(),
                    abi: abi.clone(),
                }),
                _ => None,
            })
            .collect()
    };
    // The root reaches both branches even when the installed facade cannot reach the owner.
    let mut modules = vec![
        BytecodeModule {
            identity: ModuleIdentity::single_file("root"),
            dependencies: vec![ModuleRef::new(1), ModuleRef::new(2)],
            ..Default::default()
        },
        BytecodeModule {
            identity: facade.clone(),
            trait_references: inferred,
            dependencies: if matches!(case, Product::Sibling) {
                vec![]
            } else {
                vec![ModuleRef::new(2)]
            },
            ..Default::default()
        },
        BytecodeModule {
            identity: ModuleIdentity::single_file("intermediate"),
            dependencies: vec![ModuleRef::new(3)],
            ..Default::default()
        },
        owner,
    ];
    if let Some(later) = later {
        let mut binding = free_function_program(&later.to_declaration())
            .modules
            .remove(0);
        binding.dependencies.push(ModuleRef::new(3));
        let slot = ModuleRef::new(modules.len());
        modules[0].dependencies.push(slot);
        modules.push(binding);
    }
    let program = ProgramFixture {
        root: ModuleRef::new(0),
        modules,
        exports: Default::default(),
    }
    .build();
    VerifiedProgram::from_bytecode(
        VerifiedBytecodeProgram::new(program, &Default::default()).unwrap(),
    )
}

#[test]
fn packaged_range_impl_proves_a_native_result_without_installing_source_as_native() {
    let cancel = Default::default();
    let (seed, code) = {
        let mut sources = SourceDatabase::default();
        let root = sources
            .set(
                "ranges.kgr",
                include_str!("../../../tests/fixtures/execution/authored-range-bounds.kgr").into(),
                SourceLayer::Base,
            )
            .unwrap();
        let source = include_foundation(sources.snapshot(), &cancel).unwrap();
        let mut db = AnalysisDatabase::default();
        let snapshot = db.snapshot(source, &cancel).unwrap();
        let checked = snapshot.check_program(root, &cancel).unwrap();
        let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
        let mir = lower_program_to_mir(&input, &Default::default()).unwrap();
        let code = lower_program_to_bytecode(&mir, &cancel).unwrap();
        let seed = DeclarationCatalog::default()
            .with_verified_modules(
                &code,
                [
                    &Protocol::From.module(),
                    &Protocol::Add.module(),
                    &Protocol::PartialEq.module(),
                    binding::option_declaration().module(),
                    binding::result_declaration().module(),
                ],
            )
            .unwrap();
        (seed, code)
    };
    let convert = Protocol::From.module();
    let forward = seed
        .trait_reference(&path(&convert, DefinitionKind::Trait, "TryFrom"))
        .unwrap();
    let adapter = forward.contract.conversion_adapter.as_ref().unwrap();
    assert_eq!(adapter.method, forward.method("try_from").unwrap().id());
    let ops = Protocol::Add.module();
    let bounds = seed
        .trait_reference(&path(&ops, DefinitionKind::Trait, "RangeBounds"))
        .unwrap()
        .apply([Type::i32()])
        .unwrap();
    let range = seed
        .type_reference(&path(&ops, DefinitionKind::NativeType, "RangeInclusive"))
        .unwrap();
    assert_eq!(
        seed.named_type(&ops, "RangeInclusive").unwrap().id(),
        range.id()
    );
    let importer = code.program().modules[code.program().root.index()]
        .identity
        .clone();
    let record = ModuleDecl::new(importer.clone());
    let mut factory = ModuleBuilder::from_declaration(record, &seed, Default::default()).unwrap();
    let create = factory
        .define_function(FunctionDecl::new("make").returns(bounds.ty()))
        .unwrap();
    let value = range.apply([Type::i32()]).unwrap();
    assert!(
        matches!((value.abi()).kind(), TyKind::Range(element, RangeKind::Inclusive) if **element == *Type::i32().abi())
    );
    factory.function(&create, |f| f.produces(value)).unwrap();
    factory
        .bind(
            create,
            NativeBinding::new(vec![], Codec::Value, |_| {
                panic!("preparation is not execution")
            }),
        )
        .unwrap();
    let module = factory.finish().unwrap();
    assert_eq!(module.catalog().source_impls.len(), 1);
    assert!(seed.source_impls.len() > 1);
    let seed_tables = Arc::downgrade(&module.authored_seed.as_ref().unwrap().source_impls);
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    assert!(runtime.native_entries.catalog.source_impls.is_empty());
    assert!(runtime.native_entries.catalog.implementations.is_empty());
    // All nominal declarations still match, but this independently verified owner
    // has no RangeInclusive implementation. Registering the Rust entry cannot supply it.
    let required = module.catalog().authored_contracts();

    let input = ProgramFixture {
        root: ModuleRef::new(0),
        exports: Default::default(),
        modules: vec![
            BytecodeModule {
                identity: importer,
                dependencies: vec![ModuleRef::new(1)],
                ..Default::default()
            },
            BytecodeModule {
                identity: ops,
                public_items: required
                    .types
                    .values()
                    .cloned()
                    .map(PublicItem::Type)
                    .chain(required.traits.values().cloned().map(PublicItem::Trait))
                    .collect(),
                ..Default::default()
            },
        ],
    }
    .build();
    let missing = VerifiedBytecodeProgram::new(input, &cancel).unwrap();
    let error = runtime
        .load_verified_program("missing impl", VerifiedProgram::from_bytecode(missing))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires the exact authored implementation"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    drop(module);
    drop(seed);
    assert!(
        seed_tables.upgrade().is_none(),
        "installed requirements retained the complete proof seed"
    );
    let publication = code.product_identity();
    let loaded = runtime
        .load_verified_program("matching impl", VerifiedProgram::from_bytecode(code))
        .unwrap();
    let selected = runtime.select_program(&loaded).unwrap();
    for name in [binding::option_declaration(), binding::result_declaration()] {
        let view = selected.conversion_catalog();
        view.type_reference(&name).unwrap();
        assert_eq!(view.authored_origin(name.module()), Some(publication));
        assert!(!view.contains_module(name.module()));
        assert!(
            runtime
                .native_entries
                .catalog
                .type_reference(&name)
                .is_err()
        );
    }
}

#[test]
fn verified_host_schema_is_not_an_authored_nominal_contract() {
    let owner = ModuleIdentity::single_file("external");
    let declaration = path(&owner, DefinitionKind::HostType, "External").clone();
    let definition = TypeDef {
        name: "External".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
            path_access: PathAccess::ReadWrite,
        }),
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    let program = ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity: owner.clone(),
            public_items: vec![PublicItem::Type(definition.clone())],
            external_types: vec![TypeDeclaration {
                declaration,
                definition,
            }],
            ..Default::default()
        }],
        exports: Default::default(),
    }
    .build();
    let program = VerifiedBytecodeProgram::new(program, &Default::default()).unwrap();
    let error = DeclarationCatalog::default()
        .with_verified_modules(&program, [&owner])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("verified public contract requires native authority"),
        "{error}"
    );
}
