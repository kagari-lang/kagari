#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::{
    CompileResult,
    context::{ExecutionContext, JitPolicy},
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::LegacyArtifactOptions,
        source_bindings::{BindingError, NativeBindings, NativeTarget},
    },
    error::EmbeddingError,
    program::Compilation,
    runtime::tests::{
        embedding::providers::{bind_host, declaration, host_type},
        language::library_namespaces::standard_session,
    },
    test_support::execution::prepare_source_jit,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId};
use kagari_bytecode::{
    artifact::KbcArtifact,
    program::{verified::VerifiedBytecodeProgram, verify_program},
    verifier::BytecodeVerificationError,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{
    declarations::{
        TypeDeclaration,
        callable::CallableImplementation,
        host::{
            HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::PublicItem,
};
use kagari_runtime::native::{builder::ModuleBuilder, declarations::FunctionDecl, types::Type};
use kagari_runtime::{
    error::RuntimeErrorKind,
    host::{HostError, HostObjectId, HostSchemaEpoch},
    module::entry::ProgramEntry,
    native::{catalog::DeclarationCatalog, host, installation::source::HostRegistrations},
    value::{carriers::RootedValue, kind::ObjectKind, view::ValueView},
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceLayer, SourceSnapshot},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::sync::{Arc, Mutex};

fn verified_owner(
    engine: &KagariEngine,
    source: SourceSnapshot,
    file: FileId,
) -> VerifiedBytecodeProgram {
    let checked = engine
        .compile_snapshot(source, file, &Default::default())
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    artifact
        .into_verified(&Default::default(), &Default::default())
        .unwrap()
        .into_bytecode()
}

fn owner_catalog(baseline: &VerifiedBytecodeProgram) -> DeclarationCatalog {
    let owner = &baseline.program().modules[baseline.program().root.index()].identity;
    DeclarationCatalog::default()
        .with_builtin_core(&Default::default())
        .unwrap()
        .with_verified_modules(baseline, [owner])
        .unwrap()
}

fn trait_path(owner: &ModuleIdentity, name: &str) -> DefinitionId {
    DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Trait, name, 0)
        .unwrap()
}

#[test]
fn source_trait_dependency_aliases_remain_scoped_to_the_provider() {
    let contract = declaration(
        "pkg",
        &["scope"],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-scoped-contract.kgr"),
    );
    let provider = declaration(
        "demo",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-scoped-provider.kgr"),
    );
    let engine = trait_engine(
        contract,
        NativeBindings::new(&provider),
        trait_packages(false),
    )
    .unwrap();
    let (file, snapshot) = trait_client(
        &engine,
        "use demo::Counter; use pkg::scope::Visible; fn take<T: Visible>(value: T) {} pub fn check(value: Counter) { take(value); }",
    );
    let checked = engine
        .compile_snapshot(snapshot, file, &Default::default())
        .unwrap();
    engine.emit_artifact(&checked, Default::default()).unwrap();

    let (ordinary, snapshot) = trait_client(
        &engine,
        "use rules::scope::Visible; use pkg::scope::Marker;",
    );
    let signatures = engine.declarations(snapshot, &Default::default()).unwrap();
    let diagnostics = signatures
        .module(ordinary)
        .unwrap()
        .signature_diagnostics(&Default::default())
        .unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::UnknownName { .. })),
        "{diagnostics:?}"
    );
    assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::ImportNotPublic { path } if path == "pkg::scope::Marker")), "{diagnostics:?}");
}

#[test]
fn source_trait_reference_uses_explicit_binding_and_portable_abi() {
    let original =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-pin-contract.kgr");
    let changed_source =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-pin-changed-contract.kgr");
    let contract = |text| declaration("pkg", &["api"], text);
    let source = include_str!("../../../../../tests/fixtures/embedding/host/trait-pin-client.kgr");
    let provider = declaration(
        "demo",
        &["counter"],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-pin-provider.kgr"),
    );
    let trait_path = trait_path(contract(original).identity(), "Readable");
    let importer = ModuleIdentity::root("client");
    let author = KagariEngine::default();
    let file = author
        .bind_module("mem://readable", contract(original).identity().clone())
        .unwrap();
    author
        .set_source("mem://readable", original.into(), SourceLayer::Base)
        .unwrap();
    let baseline = verified_owner(&author, author.source_snapshot(), file);
    // The Runtime consumer independently pins the exact public ABI in its registration.
    let mut runtime_pin = ModuleBuilder::new("client", &owner_catalog(&baseline)).unwrap();
    runtime_pin.reference_trait(&trait_path).unwrap();
    assert!(runtime_pin.reference_trait(&trait_path).is_err());
    let runtime_pin = runtime_pin.finish().unwrap();
    assert_eq!(
        runtime_pin
            .required_source_traits()
            .iter()
            .collect::<Vec<_>>(),
        [&trait_path]
    );

    let bind = || {
        let mut bindings = NativeBindings::new(&provider);
        bind_counter_make(&mut bindings, Default::default());
        let policy = HostCallPolicy {
            passing: vec![HostPassingStyle::SharedBorrow],
            effects: Default::default(),
        };
        bind_host(
            &mut bindings,
            NativeTarget::ImplMethod {
                header: "impl Readable for Counter",
                method: "get",
            },
            policy.clone(),
            host::callback(policy, |context, values| {
                context.runtime_mut().collect_garbage().unwrap();
                assert_eq!(values.len(), 1);
                assert_eq!(values[0].kind(), Some(ObjectKind::HostRoot));
                let root = context.runtime().host().root(HostObjectId(7)).unwrap();
                assert_eq!(
                    context
                        .borrows()
                        .borrow_unique(root.object_id(), root.type_id())
                        .unwrap_err()
                        .kind(),
                    RuntimeErrorKind::HostBorrowConflict
                );
                Ok(ValueView::from(42))
            }),
        );
        bindings
    };
    let mut missing_binding = NativeBindings::new(&provider);
    bind_counter_make(&mut missing_binding, Default::default());
    let error = trait_engine(contract(original), missing_binding, trait_packages(false))
        .err()
        .unwrap();
    assert!(format!("{error:?}").contains("binding"), "{error:?}");

    let engine = trait_engine(contract(original), bind(), trait_packages(false)).unwrap();
    let (main, capture) = trait_client(&engine, source);
    let checked = engine
        .compile_snapshot(capture, main, &Default::default())
        .unwrap();
    let artifact = engine
        .emit_artifact(&checked, LegacyArtifactOptions::default())
        .unwrap();
    let artifact = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let prepared =
        Compilation::from_artifact(artifact.clone(), &Default::default(), &Default::default())
            .unwrap();
    let context = ExecutionContext {
        jit_policy: JitPolicy::Disabled,
        ..Default::default()
    };
    let mut runtime = engine.runtime(context.clone());
    runtime_pin.install(&mut runtime).unwrap();
    let ty = runtime
        .types()
        .get_by_name("demo::counter::Counter")
        .unwrap()
        .id;
    runtime
        .register_host_root(HostObjectId(7), ty, HostSchemaEpoch::new(0))
        .unwrap();
    let loaded = runtime
        .load_program(prepared.program(), Default::default())
        .unwrap();
    let report = runtime
        .execute(&loaded, ProgramEntry::Main, &[], &context)
        .unwrap();
    assert_eq!(report.return_value.as_i32(), Some(42));
    // Public lookup still works without a reference record, but the installed
    // module must not accept omission of its declared requirement.
    let imported = artifact.clone();
    let mut omitted = imported.program.clone();
    let provider = omitted
        .modules
        .iter_mut()
        .find(|module| module.identity == importer)
        .unwrap();
    let required = trait_path.clone();
    assert!(
        provider
            .trait_references
            .iter()
            .any(|r| r.declaration == required)
    );
    provider
        .trait_references
        .retain(|r| r.declaration != required);
    let omitted =
        KbcArtifact::from_program(omitted, Default::default(), &Default::default()).unwrap();
    let omitted =
        Compilation::from_artifact(omitted, &Default::default(), &Default::default()).unwrap();
    let error = runtime
        .load_program(omitted.program(), Default::default())
        .unwrap_err();
    assert!(
        format!("{error:?}").contains("source trait references differ"),
        "{error:?}"
    );
    // A source edit cannot reuse the old captured provider closure.
    engine
        .bind_module("mem://readable", contract(original).identity().clone())
        .unwrap();
    engine
        .set_source(
            "mem://readable",
            changed_source.into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let error = engine
        .compile_snapshot(
            engine.source_snapshot().with_packages(trait_packages(true)),
            main,
            &Default::default(),
        )
        .unwrap_err();
    assert!(
        matches!(error, EmbeddingError::ProviderBinding(ref reason) if matches!(reason.as_ref(), BindingError::CaptureMismatch(owner) if owner == contract(original).identity())),
        "{error:?}"
    );

    let changed_engine =
        trait_engine(contract(changed_source), bind(), trait_packages(false)).unwrap();
    let (main, capture) = trait_client(&changed_engine, source);
    let changed = changed_engine
        .emit_artifact(
            &changed_engine
                .compile_snapshot(capture, main, &Default::default())
                .unwrap(),
            Default::default(),
        )
        .unwrap();
    // Even before checking installation pins, verification rejects a carried
    // requirement that omits the new default from its own reachable owner's ABI.
    let mut inconsistent = changed.program.clone();
    let required = trait_path;
    let requirement = inconsistent
        .modules
        .iter_mut()
        .find(|m| m.identity == importer)
        .unwrap()
        .trait_references
        .iter_mut()
        .find(|r| r.declaration == required)
        .unwrap();
    let extra = requirement
        .abi
        .methods
        .iter()
        .position(|m| m.signature.name == "extra")
        .unwrap();
    requirement.abi.methods.remove(extra);
    assert!(matches!(
        verify_program(&inconsistent, &Default::default()),
        Err(BytecodeVerificationError::InvalidInterfaceTable)
    ));
    let changed = KbcArtifact::from_bytes(&changed.to_bytes().unwrap()).unwrap();
    let changed =
        Compilation::from_artifact(changed, &Default::default(), &Default::default()).unwrap();
    let error = runtime
        .load_program(changed.program(), Default::default())
        .unwrap_err();
    assert!(
        error.to_string().contains("source trait references differ")
            || error.to_string().contains("exact public authored trait"),
        "{error:?}"
    );
}

#[test]
fn host_trait_table_is_checked_against_script_trait_signatures() {
    let source =
        "use std::hash::Hash; pub trait Readable<T: Eq + Hash> { fn get(self, amount: T) -> T; }";
    let identity = ModuleIdentity::new("pkg", ["contract"]).unwrap();
    let trait_path = trait_path(&identity, "Readable");
    let author = standard_session(Default::default());
    let file = author
        .bind_module("mem://host-trait-contract", identity.clone())
        .unwrap();
    author
        .set_source(
            "mem://host-trait-contract",
            source.into(),
            SourceLayer::Base,
        )
        .unwrap();
    let cancel = Default::default();
    // The authored contract uses the std alias for Hash and the prelude for Eq.
    let source = author
        .prepare_snapshot(
            author.source_snapshot().with_packages(trait_packages(true)),
            [identity.package()],
            &cancel,
        )
        .unwrap();
    let packages = source.packages().clone();
    let providers = owner_catalog(&verified_owner(&author, source, file));
    let build_module = |ty: Type| {
        let mut builder = ModuleBuilder::new("demo", &providers).unwrap();
        let readable = builder.reference_trait(&trait_path).unwrap();
        let mut counter = builder.define_type("Counter").unwrap();
        counter
            .external(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            })
            .unwrap();
        let counter = counter.finish().unwrap();
        assert!(
            builder
                .implement(counter.clone(), |group| {
                    group.trait_impl(readable.apply([ty.clone()])?, |_| Ok(()))
                })
                .unwrap_err()
                .to_string()
                .contains("missing method")
        );
        assert!(
            builder
                .implement(counter.clone(), |group| {
                    group.trait_impl(readable.apply([ty.clone()])?, |methods| {
                        methods.define_method(
                            FunctionDecl::new("extra").parameter("self", counter.apply([])?),
                            host::callback(
                                HostCallPolicy {
                                    passing: vec![HostPassingStyle::SharedBorrow],
                                    effects: Default::default(),
                                },
                                |_, _| Ok(ValueView::unit()),
                            ),
                        )
                    })
                })
                .unwrap_err()
                .to_string()
                .contains("unknown implementation member")
        );
        builder
            .implement(counter, |group| {
                let receiver = group.receiver();
                group.trait_impl(readable.apply([ty.clone()])?, |methods| {
                    let method_policy = HostCallPolicy {
                        passing: vec![HostPassingStyle::SharedBorrow, HostPassingStyle::Owned],
                        effects: Default::default(),
                    };
                    methods.define_method(
                        FunctionDecl::new("get")
                            .parameter("self", receiver)
                            .parameter("amount", ty.clone())
                            .returns(ty)
                            .host_policy(method_policy.clone()),
                        host::callback(method_policy, |_, args| Ok(args[1])),
                    )
                })
            })
            .unwrap();
        builder.finish().unwrap()
    };
    let module = build_module(Type::i32());
    let table = module.to_declaration();
    // Keep the real binding and verified core evidence fixed; vary only the candidate ABI.
    let [entry] = table.native_declarations().unwrap().try_into().unwrap();
    let CallableImplementation::Native(id) = entry.function.implementation else {
        unreachable!()
    };
    let binding = host::callback(
        HostCallPolicy {
            passing: vec![HostPassingStyle::SharedBorrow, HostPassingStyle::Owned],
            effects: Default::default(),
        },
        |_, args| Ok(args[1]),
    );
    let validate = |candidate| {
        ModuleBuilder::from_declaration(
            candidate,
            &providers,
            [(id.clone(), binding.clone())].into(),
        )?
        .finish()
    };
    validate(table.clone()).unwrap();
    let mut wrong_result = table.clone();
    wrong_result.implementations[0].methods[0]
        .signature
        .return_type = Ty::builtin(BuiltinType::Bool);
    assert!(
        validate(wrong_result)
            .unwrap_err()
            .to_string()
            .contains("trait implementation differs")
    );
    let mut missing = table.clone();
    missing.implementations[0].methods.clear();
    assert!(
        validate(missing)
            .unwrap_err()
            .to_string()
            .contains("missing method")
    );
    let mut wrong_argument = table.clone();
    wrong_argument.implementations[0].methods[0]
        .signature
        .params[1]
        .ty = Ty::builtin(BuiltinType::Bool);
    assert!(
        validate(wrong_argument)
            .unwrap_err()
            .to_string()
            .contains("trait implementation differs")
    );
    let mut wrong_arity = table.clone();
    wrong_arity.implementations[0]
        .trait_type
        .as_mut()
        .unwrap()
        .arguments
        .clear();
    assert!(validate(wrong_arity).is_err());
    let mut extra = table.clone();
    let mut method = extra.implementations[0].methods[0].clone();
    method.signature.name = "extra".into();
    extra.implementations[0].methods.push(method);
    assert!(validate(extra).is_err());

    let provider = declaration(
        "demo",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-table-i32-provider.kgr"),
    );
    let unbounded = declaration(
        "demo",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-table-f32-provider.kgr"),
    );
    let contract = |text| declaration("pkg", &["contract"], text);
    let source =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-table-contract.kgr");
    let engine = trait_engine(
        contract(source),
        bind_trait_table(&provider, "impl Readable<i32> for Counter"),
        packages.clone(),
    )
    .unwrap();
    let (file, snapshot) = trait_client(&engine, "use demo::Counter; fn accept(value: Counter) {}");
    assert!(
        engine
            .compile_snapshot(snapshot.with_packages(packages.clone()), file, &cancel)
            .is_ok()
    );

    let error = trait_engine(
        contract(source),
        bind_trait_table(&unbounded, "impl Readable<f32> for Counter"),
        packages.clone(),
    )
    .err()
    .unwrap();
    let diagnostic = format!("{error:?}");
    assert!(
        diagnostic.contains("GenericBoundNotSatisfied") && diagnostic.contains("Eq"),
        "{diagnostic}"
    );
    // Installation reports the first invalid signature; the analyzer retains both bounds.
    let analyzer = standard_session(Default::default());
    let mut provider_file = None;
    for (uri, document) in [
        ("mem://trait-contract", contract(source)),
        ("mem://unbounded-provider", unbounded),
    ] {
        analyzer
            .bind_module(uri, document.identity().clone())
            .unwrap();
        provider_file = Some(
            analyzer
                .set_source(uri, document.text().into(), SourceLayer::Base)
                .unwrap(),
        );
    }
    let signatures = analyzer
        .declarations(
            analyzer.source_snapshot().with_packages(packages.clone()),
            &cancel,
        )
        .unwrap();
    let diagnostics = signatures
        .module(provider_file.unwrap())
        .unwrap()
        .signature_diagnostics(&cancel)
        .unwrap();
    for bound in ["Eq", "Hash"] {
        assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. } if trait_name == bound)), "{diagnostics:?}");
    }

    let changed =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-table-changed.kgr");
    let error = trait_engine(
        contract(changed),
        bind_trait_table(&provider, "impl Readable<i32> for Counter"),
        packages,
    )
    .err()
    .unwrap();
    let diagnostic = format!("{error:?}");
    assert!(
        diagnostic.contains("TraitMethodMismatch")
            && diagnostic.contains("return type expected `bool`, found `i32`"),
        "{diagnostic}"
    );
}

fn bind_trait_table<'a>(provider: &'a ModuleDecl, header: &str) -> NativeBindings<'a> {
    let mut bindings = NativeBindings::new(provider);
    let policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow, HostPassingStyle::Owned],
        effects: Default::default(),
    };
    bind_host(
        &mut bindings,
        NativeTarget::ImplMethod {
            header,
            method: "get",
        },
        policy.clone(),
        host::callback(policy, |_, args| Ok(args[1])),
    );
    bindings
}

fn trait_packages(client: bool) -> PackageEnvironment {
    let scope = |edges: &[(&str, &str)]| PackageScope {
        dependency_aliases: edges
            .iter()
            .map(|(alias, package)| ((*alias).into(), PackageId::new(*package)))
            .collect(),
        ..Default::default()
    };
    let mut packages = [
        (PackageId::new("demo"), scope(&[("rules", "pkg")])),
        (PackageId::new("pkg"), PackageScope::default()),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    if client {
        packages.insert(
            PackageId::new("client"),
            scope(&[("pkg", "pkg"), ("demo", "demo")]),
        );
    }
    PackageEnvironment::new(packages).unwrap()
}

fn trait_client(engine: &KagariEngine, text: &str) -> (FileId, SourceSnapshot) {
    let uri = "mem://trait-client";
    engine
        .bind_module(uri, ModuleIdentity::root("client"))
        .unwrap();
    let file = engine
        .set_source(uri, text.into(), SourceLayer::Base)
        .unwrap();
    (
        file,
        engine.source_snapshot().with_packages(trait_packages(true)),
    )
}

fn counter_type(provider: &ModuleDecl) -> TypeDeclaration {
    host_type(
        provider,
        "Counter",
        HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Metadata,
        },
    )
}

fn bind_counter_make(bindings: &mut NativeBindings<'_>, trace: Arc<Mutex<Vec<&'static str>>>) {
    let make_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    bind_host(
        bindings,
        NativeTarget::Function { name: "make" },
        make_policy.clone(),
        host::callback(make_policy, move |context, _| {
            trace.lock().unwrap().push("make");
            let root = context.runtime().host().root(HostObjectId(7)).unwrap();
            let root = context.runtime_mut().host_root_value(root).unwrap();
            context
                .import(&root)
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
}

fn trait_engine(
    contract: ModuleDecl,
    bindings: NativeBindings<'_>,
    packages: PackageEnvironment,
) -> CompileResult<KagariEngine> {
    let mut builder = KagariEngine::builder().unwrap();
    let provider = bindings.declaration();
    builder.install_standard_and_providers(
        None,
        &[provider.clone(), contract],
        packages,
        vec![bindings],
        HostRegistrations {
            types: vec![counter_type(provider)],
            ..Default::default()
        },
        &Default::default(),
    )?;
    builder.build()
}

#[test]
fn host_trait_bound_calls_use_bound_methods_across_execution_routes() {
    let source =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-bound-client.kgr");
    let contract = |text| declaration("pkg", &["host_trait"], text);
    let public =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-bound-contract.kgr");
    let private =
        include_str!("../../../../../tests/fixtures/embedding/host/trait-bound-private.kgr");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let provider = declaration(
        "demo",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-bound-provider.kgr"),
    );
    let bind = || {
        let mut bindings = NativeBindings::new(&provider);
        bind_counter_make(&mut bindings, calls.clone());
        for (header, name, result) in [
            (
                "impl Readable<i32> for Counter",
                "number",
                RootedValue::from(42_i32),
            ),
            (
                "impl Readable<bool> for Counter",
                "flag",
                RootedValue::from(true),
            ),
        ] {
            let trace = calls.clone();
            let policy = HostCallPolicy {
                passing: vec![HostPassingStyle::SharedBorrow],
                effects: Default::default(),
            };
            bind_host(
                &mut bindings,
                NativeTarget::ImplMethod {
                    header,
                    method: "get",
                },
                policy.clone(),
                host::callback(policy, move |cx, args| {
                    trace.lock().unwrap().push(name);
                    assert_eq!(args.len(), 1);
                    assert_eq!(args[0].kind(), Some(ObjectKind::HostRoot));
                    cx.import(&result)
                        .map_err(|error| HostError::new(error.to_string()))
                }),
            );
        }
        bindings
    };
    let error = trait_engine(contract(private), bind(), trait_packages(false))
        .err()
        .unwrap();
    assert!(
        format!("{error:?}").contains("ImportNotPublic"),
        "{error:?}"
    );

    let unimplemented = declaration(
        "demo",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-bound-unimplemented.kgr"),
    );
    let unimplemented_bindings = || {
        let mut bindings = NativeBindings::new(&unimplemented);
        bind_counter_make(&mut bindings, calls.clone());
        bindings
    };
    let private_engine = trait_engine(
        contract(private),
        unimplemented_bindings(),
        trait_packages(false),
    )
    .unwrap();
    let (foreign, snapshot) = trait_client(&private_engine, "use pkg::host_trait::Readable;");
    let signatures = private_engine
        .declarations(snapshot, &Default::default())
        .unwrap();
    let diagnostics = signatures
        .module(foreign)
        .unwrap()
        .signature_diagnostics(&Default::default())
        .unwrap();
    assert!(
        matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::ImportNotPublic { path } if path == "pkg::host_trait::Readable")),
        "{diagnostics:?}"
    );
    let engine = trait_engine(contract(public), bind(), trait_packages(false)).unwrap();
    let (file, snapshot) = trait_client(&engine, source);
    let checked = engine
        .compile_snapshot(snapshot, file, &Default::default())
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let executable = artifact
        .program
        .modules
        .iter()
        .find(|module| module.identity == *contract(public).identity())
        .unwrap();
    assert!(executable.trait_contracts.is_empty());
    assert!(
        executable
            .public_items
            .iter()
            .any(|item| matches!(item, PublicItem::Trait(abi) if abi.name == "Readable"))
    );
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        calls.lock().unwrap().clear();
        let artifact = if encoded {
            KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
        } else {
            artifact.clone()
        };
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        let counter_id = runtime.types().get_by_name("demo::Counter").unwrap().id;
        runtime
            .register_host_root(HostObjectId(7), counter_id, HostSchemaEpoch::new(0))
            .unwrap();
        let loaded_program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        let report = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &loaded_program,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        assert_eq!(report.return_value.as_i32().unwrap(), 42);
        assert_eq!(*calls.lock().unwrap(), ["make", "flag", "make", "number"]);
    }
    let overlap = declaration(
        "demo",
        &[],
        include_str!("../../../../../tests/fixtures/embedding/host/trait-bound-overlap.kgr"),
    );
    let error = trait_engine(
        contract(public),
        NativeBindings::new(&overlap),
        trait_packages(false),
    )
    .err()
    .unwrap();
    assert!(
        format!("{error:?}").to_lowercase().contains("overlap"),
        "{error:?}"
    );
    let engine = trait_engine(
        contract(public),
        unimplemented_bindings(),
        trait_packages(false),
    )
    .unwrap();
    let (file, snapshot) = trait_client(&engine, source);
    let error = engine
        .compile_snapshot(snapshot, file, &Default::default())
        .unwrap_err();
    assert!(
        format!("{error:?}").contains("KG_TYPE_GENERIC_BOUND_NOT_SATISFIED"),
        "{error:?}"
    );
}
