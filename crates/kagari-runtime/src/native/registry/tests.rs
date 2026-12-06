//! Detached executable declarations are linked independently of their input producer.

use crate::{
    Runtime,
    host::path_fingerprint::AdmittedPaths,
    interpreter_tests::common::{compile_test_bytecode, round_trip_bytecode},
    module::VerifiedProgram,
    native::{
        assembly::{ModuleDefinition, ModuleSetBuilder, draft::TraitImplementation},
        binding::{Codec, NativeBinding},
        builder::ModuleBuilder,
        catalog::DeclarationCatalog,
        declarations::{FunctionDecl, MethodDecl},
        module::NativeModule,
        registry::DependencyValidation,
        storage::NativeStorage,
        types::Type,
    },
    test_support::{
        bytecode::load_bytecode,
        native::program::{ProgramFixture, free_function_program},
    },
    value::view::ValueView,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{
    module::BytecodeModule,
    program::{ModuleRef, verified::VerifiedBytecodeProgram},
};
use kagari_exec::{
    declarations::{
        TypeDef, TypeDefKind, callable::CallableImplementation, native::NativeStorageLayout,
    },
    exec_types::{ConcreteFunctionIdentity, PublicItem},
    native_import::NativeImport,
};
use kagari_types::{
    callable::Signature,
    language::{Protocol, binding::future_declaration},
    ty::{GenericBound, GenericParam, TyKind},
};

#[test]
fn a_verified_sibling_does_not_supply_a_native_binding() {
    let mut builder = ModuleBuilder::new("dependency::provider", &Default::default()).unwrap();
    let function = builder
        .define_function(FunctionDecl::new("value").returns(Type::i32()))
        .unwrap();
    builder
        .bind(
            function,
            NativeBinding::new([], Codec::Exact(Type::i32()), |_| {
                panic!("linking must not invoke the native binding")
            }),
        )
        .unwrap();
    let module = builder.finish().unwrap();
    let mut runtime = Runtime::default();
    module.install(&mut runtime).unwrap();
    let mut fixture = ProgramFixture::from(free_function_program(module.declaration()));
    fixture.exports = Default::default();
    fixture.modules.push(BytecodeModule {
        identity: ModuleIdentity::root("sibling"),
        ..Default::default()
    });
    fixture.modules.push(BytecodeModule {
        identity: ModuleIdentity::root("consumer"),
        dependencies: vec![ModuleRef::new(0), ModuleRef::new(1)],
        ..Default::default()
    });
    fixture.root = ModuleRef::new(2);
    let program = VerifiedProgram::new(fixture.build(), &Default::default()).unwrap();
    let [provider, sibling, consumer] = program.modules() else {
        panic!("expected three modules")
    };
    let import = &provider.native_imports[0];
    let mut validated = DependencyValidation::default();
    let paths = AdmittedPaths::default();
    runtime
        .native_entries
        .link(import, consumer, &program, &mut validated, &paths)
        .unwrap();
    let error = runtime
        .native_entries
        .link(import, sibling, &program, &mut validated, &paths)
        .unwrap_err();
    assert_eq!(
        error.kind(),
        crate::error::RuntimeErrorKind::ModuleValidation
    );
    assert!(
        error
            .to_string()
            .contains("native provider is not a dependency"),
        "{error}"
    );
}

#[test]
fn authored_future_rejects_a_competing_owner_and_wrong_storage_contract() {
    let name = future_declaration();
    let mut runtime = Runtime::default();
    let mut duplicate = ModuleBuilder::new("kagari-core::future", &Default::default()).unwrap();
    let mut ty = duplicate.define_type("Future").unwrap();
    ty.type_parameter("Output").unwrap();
    ty.native_storage(NativeStorage::future()).unwrap();
    let ty = ty.finish().unwrap();
    assert_eq!(ty.id(), name);
    let error = duplicate
        .finish()
        .unwrap()
        .install(&mut runtime)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("built-in package belongs to authored core source"),
        "{error}"
    );

    let owner = name.clone();
    let artifact = ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity: name.module().clone(),
            public_items: vec![PublicItem::Type(TypeDef {
                name: "Future".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![GenericParam {
                    owner: owner.into(),
                    position: 0,
                }],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            })],
            ..Default::default()
        }],
        exports: Default::default(),
    }
    .build();
    let error = load_bytecode(&mut runtime, "wrong-future-storage", artifact).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("invalid public core Future declaration"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
}

#[test]
fn unused_public_pin_rejects_a_private_trait_even_without_the_importer() {
    let compile = |source| round_trip_bytecode(compile_test_bytecode(source));
    let public = compile("pub trait Marker {} trait Local {}");
    let baseline = VerifiedBytecodeProgram::new(public.clone(), &Default::default()).unwrap();
    let owner = &baseline.program().modules[baseline.program().root.index()].identity;

    let id = DefinitionId::root(owner.clone())
        .ok()
        .unwrap()
        .child(DefinitionKind::Trait, "Marker", 0)
        .ok()
        .unwrap();
    let catalog = DeclarationCatalog::default()
        .with_verified_modules(&baseline, [owner])
        .unwrap();
    let mut importer = ModuleBuilder::new("example::importer", &catalog).unwrap();
    importer.reference_trait(&id.clone()).unwrap();
    let mut runtime = Runtime::default();
    importer.finish().unwrap().install(&mut runtime).unwrap();

    let private = compile("trait Marker {} trait Local {}");
    let error = load_bytecode(&mut runtime, "owner", private).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("pinned source trait must be public: Marker"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    load_bytecode(&mut runtime, "owner", public).unwrap();
}

#[test]
fn installed_blanket_rejects_missing_implementation_evidence() {
    let mut set = ModuleSetBuilder::new(&Default::default()).unwrap();
    set.add(ModuleDefinition::new(Protocol::From.module(), |module| {
        module.package_alias("core");
        let mut traits = Vec::new();
        for (name, member, instance) in [("From", "from", false), ("Into", "into", true)] {
            let id = module.definition(DefinitionKind::Trait, name)?;
            let declaration = id.clone();
            let owner = module.reference_trait(&declaration, 1)?;
            let signature = if instance {
                MethodDecl::instance(member).returns(owner.parameter(0)?)
            } else {
                MethodDecl::static_method(member)
                    .parameter("value", owner.parameter(0)?)
                    .returns(owner.receiver()?)
            };
            let method = module.trait_method(id, signature)?;
            module.define_trait(name, 1, |contract| {
                contract.methods.push(method);
                Ok(())
            })?;
            traits.push((module.reference_method(&owner, member, 0)?, owner));
        }
        let [(from, forward), (into, reverse)]: [_; 2] = traits.try_into().ok().unwrap();
        module.trait_implementation_with(2, |parameters| {
            let source = parameters[0].clone();
            let dest = parameters[1].clone();
            let applied = forward.apply([source.clone()])?;
            let TyKind::Trait(required) = applied.abi().kind() else {
                unreachable!()
            };
            Ok(TraitImplementation {
                receiver: source,
                interface: reverse.apply([dest.clone()])?,
                bounds: vec![GenericBound {
                    ty: dest.abi().clone(),
                    constraints: vec![required.clone()],
                }],
                bindings: vec![],
            }
            .with_script_method(into, move |scope| {
                scope.trait_call(&from, dest, applied, [], [scope.parameter(0)?])
            }))
        })
    }))
    .unwrap();
    let modules = set.finish().unwrap().into_modules().unwrap();
    let provider = &modules[0];
    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    // No calls, no imports and no inconsistent product-side references. Only the
    // independent installation knows this module is missing an implementation.
    let input = ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity: Protocol::From.module(),
            public_items: provider
                .declaration()
                .traits
                .iter()
                .cloned()
                .map(PublicItem::Trait)
                .collect(),
            ..Default::default()
        }],
        exports: Default::default(),
    }
    .build();
    let error = load_bytecode(&mut runtime, "incomplete", input).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("conversion blanket differs from its installed implementation"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
}

fn provider(wide: bool) -> NativeModule {
    let mut builder =
        ModuleBuilder::new("example::detached", &DeclarationCatalog::default()).unwrap();
    let function = builder
        .define_function(FunctionDecl::new("answer").returns(if wide {
            Type::i64()
        } else {
            Type::i32()
        }))
        .unwrap();
    if wide {
        builder
            .bind(
                function,
                NativeBinding::new(vec![], Codec::Exact(Type::i64()), |_| {
                    Ok(ValueView::from(42_i64))
                }),
            )
            .unwrap();
    } else {
        builder
            .bind(
                function,
                NativeBinding::new(vec![], Codec::Exact(Type::i32()), |_| {
                    Ok(ValueView::from(42_i32))
                }),
            )
            .unwrap();
    }
    let original = builder.finish().unwrap().to_declaration();
    let catalog = DeclarationCatalog::default();
    let imported = original;
    let mut module = imported;
    let CallableImplementation::Native(entry) = module.functions[0].implementation.clone() else {
        unreachable!()
    };
    let mut alias = module.functions[0].clone();
    alias.signature.name = "alias".into();
    module.functions.push(alias);
    let binding = if wide {
        NativeBinding::new(vec![], Codec::Exact(Type::i64()), |_| {
            Ok(ValueView::from(42_i64))
        })
    } else {
        NativeBinding::new(vec![], Codec::Exact(Type::i32()), |_| {
            Ok(ValueView::from(42_i32))
        })
    };
    NativeModule::checked(
        module,
        vec![(entry, binding)],
        Default::default(),
        vec![],
        Default::default(),
        &catalog,
    )
    .unwrap()
}

#[test]
fn demanded_binding_matches_the_checked_declaration_after_detached_loading() {
    let expected = provider(false).to_declaration();

    let mut declarations = expected.native_declarations().unwrap();
    for declaration in &mut declarations {
        declaration.function.implementation =
            CallableImplementation::Native(declaration.declaration.clone());
    }
    assert_eq!(declarations.len(), 2);
    let imports = declarations
        .iter()
        .map(|declaration| NativeImport {
            instance: ConcreteFunctionIdentity {
                generated: None,
                declaration: declaration.declaration.clone(),
                arguments: vec![],
            },
            binding: declaration.declaration.clone(),
            signature: Signature {
                params: vec![],
                result: declaration.function.signature.return_type.clone(),
            },
            receiver_access: None,
            generic: None,
            result_adapter: None,
            callables: vec![],
            requirements: vec![],
        })
        .collect();
    let program = ProgramFixture {
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity: expected.identity.clone(),
            native_declarations: declarations,
            native_imports: imports,
            ..Default::default()
        }],
        exports: Default::default(),
    }
    .build();
    let program = program;
    let mut runtime = Runtime::default();
    let error = load_bytecode(&mut runtime, "missing", program.clone()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("native declaration is not installed"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    provider(true).install(&mut runtime).unwrap();
    let error = load_bytecode(&mut runtime, "mismatch", program.clone()).unwrap_err();
    assert!(
        error.to_string().contains("native declaration differs"),
        "{error}"
    );
    assert_eq!(runtime.modules().loaded_count(), 0);
    let mut runtime = Runtime::default();
    provider(false).install(&mut runtime).unwrap();
    load_bytecode(&mut runtime, "matched", program).unwrap();
    assert_eq!(runtime.modules().loaded_count(), 1);
}
