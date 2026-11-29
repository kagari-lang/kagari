//! Exact IDs remove spelling selection without becoming prechecked semantic types.
use crate::{
    analysis::{AnalysisDatabase, signatures::FileSignatures},
    hir::ty::{DefinitionExposure, TypeKind, TypeMember},
    imports::environment::{ImportEnvironment, ModuleScope},
    program::ProgramCheckError,
    typeck::check::check_signatures,
    types::TypeId,
};
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext, metadata::DefinitionMetadata,
};
use kagari_source::{
    diagnostic::{DiagnosticKind, TypePosition},
    package::PackageScope,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        FnDecl, Param, TypeDef, TypeDefKind,
        module::{ImplDecl, ModuleDecl},
        script::ScriptExpr,
    },
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
};
use std::sync::Arc;

#[test]
fn exact_type_applications_check_visibility_arity_kind_and_foreign_scope() {
    let identity = |path: &[&str]| ModuleIdentity {
        package: PackageId("exact".into()),
        path: path.iter().map(|part| (*part).into()).collect(),
    };
    let mut sources = SourceDatabase::default();
    for (name, path, text) in [
        (
            "provider",
            vec!["api"],
            include_str!("../../../../tests/fixtures/native/exact-provider.kgr"),
        ),
        (
            "consumer",
            vec!["consumer"],
            include_str!("../../../../tests/fixtures/native/exact-consumer.kgr"),
        ),
    ] {
        sources.bind_module(name, identity(&path)).unwrap();
        sources.set(name, text.into(), SourceLayer::Base).unwrap();
    }
    let context = DefinitionContext::new().unwrap();
    let hidden = context.intern_root(&identity(&["api", "hidden"])).unwrap();
    let secret = context
        .intern_child(hidden, DefinitionKind::Struct, "Secret", 0)
        .unwrap();
    let mut registration = ModuleDecl::new(ModuleIdentity {
        package: PackageId("registration".into()),
        path: vec!["bridge".into()],
    });
    let root = context.intern_root(&registration.identity).unwrap();
    let inspect = context
        .intern_child(root, DefinitionKind::Function, "inspect", 0)
        .unwrap();
    registration.functions.push(FnDecl {
        name: "inspect".into(),
        implementation: CallableImplementation::Native(inspect),
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![Param {
            name: "value".into(),
            mutable: false,
            ty: Ty::Struct(NominalTy {
                declaration: secret,
                arguments: vec![],
                associated_types: Default::default(),
            }),
        }],
        return_type: Ty::Builtin(BuiltinType::I32),
    });
    // A lexical type masks the first package alias; the second reaches the facade.
    registration.types.push(TypeDef {
        name: "Masked".into(),
        kind: TypeDefKind::Struct,
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    });
    registration.collect_definitions(&context).unwrap();
    let registration_identity = registration.identity.clone();
    let registration = Arc::new(
        DefinitionMetadata::checked(context.snapshot(), registration, &Default::default()).unwrap(),
    );
    let mut db = AnalysisDatabase::new("/exact").unwrap();
    db.set_native_modules(vec![registration.clone()]);
    db.set_import_environment(ImportEnvironment {
        modules: [(
            registration_identity.clone(),
            ModuleScope {
                packages: PackageScope {
                    dependency_aliases: ["Masked", "visible"]
                        .map(|alias| (alias.into(), identity(&[]).package))
                        .into(),
                    ..Default::default()
                },
                dependencies: [identity(&["api", "hidden"])].into(),
                ..Default::default()
            },
        )]
        .into(),
    });
    let snapshot = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = snapshot
        .files()
        .find(|file| file.source().module_identity() == &identity(&["consumer"]))
        .unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let original = &file.result().facts;
    let definitions = original.declarations.definitions();
    let api = definitions.lookup_root(&identity(&["api"])).unwrap();
    let hidden = definitions
        .lookup_root(&identity(&["api", "hidden"]))
        .unwrap();
    let public = definitions
        .lookup_child(api, DefinitionKind::Struct, "Public", 0)
        .unwrap();
    let private = definitions
        .lookup_child(api, DefinitionKind::Struct, "Private", 0)
        .unwrap();
    let secret = definitions
        .lookup_child(hidden, DefinitionKind::Struct, "Secret", 0)
        .unwrap();
    let native = snapshot
        .files()
        .find(|file| file.source().module_identity() == &registration_identity)
        .unwrap();
    assert!(
        native.result().diagnostics().is_empty(),
        "{:?}",
        native.result().diagnostics()
    );
    let signature = &native.signatures().facts().functions()[0];
    let reference = native.result().facts.lowered.module.functions[0].params[0].ty;
    assert!(matches!(
        native
            .result()
            .facts
            .lowered
            .module
            .type_ref(reference)
            .kind,
        TypeKind::Definition {
            declaration,
            exposure: None,
            ..
        } if declaration == secret
    ));
    let selected = native
        .signatures()
        .facts()
        .type_table()
        .type_ref(reference)
        .unwrap();
    assert_eq!(
        selected.exposure,
        Some(DefinitionExposure {
            module: identity(&["api"]),
            path: vec!["Exposed".into()]
        })
    );
    assert!(
        matches!(&signature.params[0].ty, TypeId::Struct(nominal) if nominal.declaration == secret)
    );
    let external = original
        .typed
        .signatures
        .functions()
        .iter()
        .find(|function| function.name == "from_exposure")
        .unwrap();
    assert_eq!(external.params[0].ty, signature.params[0].ty);
    let published = snapshot.declaration_snapshot();
    let document = published
        .render_native_document(&registration, &Default::default())
        .unwrap();
    assert!(
        document.text.contains("value: visible::api::Exposed"),
        "{}",
        document.text
    );
    let mut offline = AnalysisDatabase::new("/exact").unwrap();
    offline.set_import_environment(published.import_environment().clone());
    let path = "exports/exact-registration.kgr";
    sources
        .bind_module(path, registration_identity.clone())
        .unwrap();
    sources
        .set(path, document.text, SourceLayer::Overlay)
        .unwrap();
    let editor = offline
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    for owner in [&registration_identity, &identity(&["consumer"])] {
        let file = editor
            .files()
            .find(|file| file.source().module_identity() == owner)
            .unwrap();
        assert!(
            file.result().diagnostics().is_empty(),
            "{:?}",
            file.result().diagnostics()
        );
        let name = if owner == &registration_identity {
            "inspect"
        } else {
            "from_exposure"
        };
        let function = file
            .signatures()
            .facts()
            .functions()
            .iter()
            .find(|f| f.name == name)
            .unwrap();
        let TypeId::Struct(ty) = &function.params[0].ty else {
            panic!("expected the exposed struct")
        };
        assert_eq!(
            file.definitions()
                .resolve(ty.declaration)
                .unwrap()
                .to_path(),
            definitions.resolve(secret).unwrap().to_path()
        );
    }
    sources.close_overlay(path).unwrap();
    let consumer = definitions.lookup_root(&identity(&["consumer"])).unwrap();
    let function = definitions
        .lookup_child(consumer, DefinitionKind::Function, "accepts", 0)
        .unwrap();
    let foreign = DefinitionContext::new().unwrap();
    let root = foreign.intern_root(&identity(&["api"])).unwrap();
    let stale = foreign
        .intern_child(root, DefinitionKind::Struct, "Public", 0)
        .unwrap();

    let exposed = DefinitionExposure {
        module: identity(&["api"]),
        path: vec!["Exposed".into()],
    };
    let defining = DefinitionExposure {
        module: identity(&["api", "hidden"]),
        path: vec!["Secret".into()],
    };
    let public_route = DefinitionExposure {
        module: identity(&["api"]),
        path: vec!["Public".into()],
    };
    for (declaration, arguments, exposure, valid) in [
        (public, true, None, true),
        (public, false, None, false),
        (private, false, None, false),
        (secret, false, None, true),
        (secret, false, Some(&exposed), true),
        (secret, false, Some(&defining), false),
        (secret, true, Some(&public_route), false),
        (public, false, Some(&exposed), false),
        (function, false, None, false),
        (stale, true, Some(&public_route), false),
    ] {
        let mut lowered = original.lowered.as_ref().clone();
        let function = &lowered.module.functions[0];
        let reference = function.params[0].ty;
        let argument = function.params[1].ty;
        lowered.module.nodes.types[reference.index()].1.kind = TypeKind::Definition {
            declaration,
            exposure: exposure.cloned(),
            // Deliberately not a resolvable spelling: the ID selects the target.
            name: "diagnostic_label_only".into(),
            args: if arguments {
                [argument].into_iter().collect()
            } else {
                Default::default()
            },
            bindings: vec![],
        };
        let checked =
            check_signatures(&lowered, &original.declarations, &Default::default()).unwrap();
        if valid {
            assert!(
                checked.diagnostics().is_empty(),
                "{:?}",
                checked.diagnostics()
            );
            let TypeId::Struct(nominal) = &checked.facts().functions()[0].params[0].ty else {
                panic!("expected checked nominal type");
            };
            let selected = checked.facts().type_table().type_ref(reference).unwrap();
            assert_eq!(
                selected.exposure.as_ref(),
                Some(if declaration == secret {
                    &exposed
                } else {
                    &public_route
                })
            );
            assert_eq!(nominal.declaration, declaration);
            assert_eq!(
                nominal.arguments,
                if arguments {
                    vec![TypeId::from_name("i32").unwrap()]
                } else {
                    vec![]
                }
            );
        } else {
            assert!(
                checked.diagnostics().iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::UnknownType { .. }
                )),
                "{:?}",
                checked.diagnostics()
            );
            assert_eq!(checked.facts().functions()[0].params[0].ty, TypeId::Error);
            if exposure.is_some() {
                assert!(
                    checked
                        .facts()
                        .type_table()
                        .type_ref(reference)
                        .unwrap()
                        .exposure
                        .is_none(),
                    "invalid route must not become selected exposure evidence"
                );
            }
        }
    }

    // A second public binding makes ID-only exposure selection ambiguous. This
    // must invalidate retained signature facts even though the nominal type itself
    // has not changed; an explicit route can still select the intended binding.
    sources
        .set(
            "provider",
            format!(
                "{}\npub use self::hidden::Secret as Alternate;\n",
                include_str!("../../../../tests/fixtures/native/exact-provider.kgr")
            ),
            SourceLayer::Base,
        )
        .unwrap();
    let changed = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let native = changed
        .files()
        .find(|file| file.source().module_identity() == &registration_identity)
        .unwrap();
    assert!(
        native
            .result()
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(diagnostic.kind, DiagnosticKind::UnknownType { .. })),
        "{:?}",
        native.result().diagnostics()
    );
    let error = changed
        .declaration_snapshot()
        .render_native_document(&registration, &Default::default())
        .unwrap_err();
    assert!(
        error.to_string().contains("no accessible source spelling"),
        "{error}"
    );
    let mut lowered = native.result().facts.lowered.as_ref().clone();
    let reference = lowered.module.functions[0].params[0].ty;
    let TypeKind::Definition { exposure, .. } =
        &mut lowered.module.nodes.types[reference.index()].1.kind
    else {
        panic!("expected structured application");
    };
    *exposure = Some(exposed.clone());
    let checked = check_signatures(
        &lowered,
        &native.result().facts.declarations,
        &Default::default(),
    )
    .unwrap();
    assert!(
        checked.diagnostics().is_empty(),
        "{:?}",
        checked.diagnostics()
    );
    assert_eq!(
        checked
            .facts()
            .type_table()
            .type_ref(reference)
            .unwrap()
            .exposure,
        Some(exposed.clone())
    );

    // A retained route is never authority after its public binding disappears.
    sources
        .set(
            "provider",
            include_str!("../../../../tests/fixtures/native/exact-provider.kgr")
                .replace("as Exposed", "as Alternate"),
            SourceLayer::Base,
        )
        .unwrap();
    let changed = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let native = changed
        .files()
        .find(|file| file.source().module_identity() == &registration_identity)
        .unwrap();
    assert!(
        native.result().diagnostics().is_empty(),
        "{:?}",
        native.result().diagnostics()
    );
    let reference = native.result().facts.lowered.module.functions[0].params[0].ty;
    assert_eq!(
        native
            .signatures()
            .facts()
            .type_table()
            .type_ref(reference)
            .unwrap()
            .exposure,
        Some(DefinitionExposure {
            module: identity(&["api"]),
            path: vec!["Alternate".into()]
        })
    );
    let mut lowered = native.result().facts.lowered.as_ref().clone();
    let TypeKind::Definition { exposure, .. } =
        &mut lowered.module.nodes.types[reference.index()].1.kind
    else {
        panic!("expected structured application");
    };
    *exposure = Some(exposed);
    let checked = check_signatures(
        &lowered,
        &native.result().facts.declarations,
        &Default::default(),
    )
    .unwrap();
    assert!(
        checked
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(diagnostic.kind, DiagnosticKind::UnknownType { .. }))
    );
    assert!(
        checked
            .facts()
            .type_table()
            .type_ref(reference)
            .unwrap()
            .exposure
            .is_none()
    );
}

#[test]
fn exact_associated_binding_checks_member_owner_and_current_source_arity() {
    let identity = |module: &str| ModuleIdentity {
        package: PackageId("exact_members".into()),
        path: vec![module.into()],
    };
    let provider = identity("provider");
    let bridge = identity("bridge");
    let path = "exact-member-provider.kgr";
    let text = include_str!("../../../../tests/fixtures/native/exact-member-provider.kgr");
    let mut sources = SourceDatabase::default();
    sources.bind_module(path, provider.clone()).unwrap();
    let source = sources.set(path, text.into(), SourceLayer::Base).unwrap();

    let cancel = Default::default();
    let context = DefinitionContext::new().unwrap();
    let root = context.intern_root(&provider).unwrap();
    let primary = context
        .intern_child(root, DefinitionKind::Trait, "Primary", 0)
        .unwrap();
    let item = context
        .intern_child(primary, DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let root = context.intern_root(&bridge).unwrap();
    let inspect = context
        .intern_child(root, DefinitionKind::Function, "inspect", 0)
        .unwrap();
    let mut registration = ModuleDecl::new(bridge.clone());
    registration.functions.push(FnDecl {
        name: "inspect".into(),
        implementation: CallableImplementation::Native(inspect),
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![Param {
            name: "value".into(),
            mutable: false,
            ty: Ty::Trait(NominalTy {
                declaration: primary,
                arguments: vec![],
                associated_types: [(item, Ty::Builtin(BuiltinType::I32))].into(),
            }),
        }],
        return_type: Ty::Builtin(BuiltinType::I32),
    });
    let definitions = registration.collect_definitions(&context).unwrap();
    let registration = DefinitionMetadata::checked(definitions, registration, &cancel).unwrap();
    let mut db = AnalysisDatabase::new("/exact-members").unwrap();
    db.set_native_modules(vec![Arc::new(registration)]);

    let valid = db.signatures(sources.snapshot(), &cancel).unwrap();
    let registered = valid
        .declaration_snapshot()
        .files()
        .find(|file| file.source().module_identity() == &bridge)
        .unwrap()
        .source()
        .id();
    let native = valid.file(registered).unwrap();
    assert!(
        native.diagnostics().is_empty(),
        "{:?}",
        native.diagnostics()
    );
    let definitions = native.definitions();
    let root = definitions.lookup_root(&provider).unwrap();
    let member = |name| {
        let owner = definitions
            .lookup_child(root, DefinitionKind::Trait, name, 0)
            .unwrap();
        let item = definitions
            .lookup_child(owner, DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        (owner, item)
    };
    let (primary, item) = member("Primary");
    let (_, other_item) = member("Other");
    assert_ne!(item, other_item);
    let assert_exact_binding = |file: &FileSignatures| {
        let module = &file.lowered().module;
        let reference = module.functions[0].params[0].ty;
        let TypeKind::Definition {
            declaration,
            args,
            bindings,
            ..
        } = &module.type_ref(reference).kind
        else {
            panic!("expected an exact trait application");
        };
        assert_eq!(*declaration, primary);
        assert!(args.is_empty());
        let [(TypeMember::Definition { declaration, name }, value)] = bindings.as_slice() else {
            panic!("expected an exact associated binding");
        };
        assert_eq!(*declaration, item);
        assert_eq!(name, "Item");
        assert!(matches!(&module.type_ref(*value).kind, TypeKind::Named(name) if name == "i32"));
        reference
    };
    let reference = assert_exact_binding(native);
    let sig = native.signatures().facts();
    let TypeId::Trait(applied) = &sig.functions()[0].params[0].ty else {
        panic!("expected a checked trait application");
    };
    assert_eq!(applied.declaration, primary);
    assert_eq!(applied.associated_types.len(), 1);
    assert_eq!(
        applied.associated_types[&item],
        TypeId::Builtin(BuiltinType::I32)
    );

    // Record validation rejects a wrong parent. Inject only the ID into the
    // adopted HIR so the signature checker sees the same spelling and valid scope.
    let mut injected = native.lowered().clone();
    let TypeKind::Definition { bindings, .. } =
        &mut injected.module.nodes.types[reference.index()].1.kind
    else {
        unreachable!();
    };
    let TypeMember::Definition { declaration, .. } = &mut bindings[0].0 else {
        unreachable!();
    };
    *declaration = other_item;
    let wrong_owner = check_signatures(&injected, native.declarations(), &cancel).unwrap();

    // A source-only arity edit invalidates a real registration without changing its IDs.
    sources
        .set(
            path,
            text.replacen("type Item;", "type Item<T>;", 1),
            SourceLayer::Overlay,
        )
        .unwrap();
    let edited = db.signatures(sources.snapshot(), &cancel).unwrap();
    let provider_diagnostics = edited.file(source).unwrap().diagnostics();
    assert!(provider_diagnostics.is_empty(), "{provider_diagnostics:?}");
    let stale = edited.file(registered).unwrap();
    let stale_reference = assert_exact_binding(stale);
    for (case, result, reference) in [
        ("wrong owner", &wrong_owner, reference),
        (
            "stale member arity",
            stale.signatures().as_ref(),
            stale_reference,
        ),
    ] {
        let diagnostics = result.diagnostics();
        assert!(
            diagnostics.iter().any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::UnknownType {
                    type_name,
                    function_name,
                    position: TypePosition::Parameter,
                } if type_name == "exact_members::provider::Primary<Item = i32>"
                    && function_name == "inspect"
            )),
            "{case}: {diagnostics:?}"
        );
        let facts = result.facts();
        assert_eq!(facts.functions()[0].params[0].ty, TypeId::Error, "{case}");
        assert_eq!(
            facts.type_table().type_ref(reference).unwrap().ty,
            TypeId::Error,
            "{case}"
        );
    }
}

#[test]
fn invalid_exact_type_cannot_be_hidden_in_a_bound_or_projection() {
    let identity = |name: &str| ModuleIdentity {
        package: PackageId("shape".into()),
        path: vec![name.into()],
    };
    let provider = identity("provider");
    let bridge = identity("bridge");
    let context = DefinitionContext::new().unwrap();
    let provider_root = context.intern_root(&provider).unwrap();
    let bridge_root = context.intern_root(&bridge).unwrap();
    let child = |owner, kind, name| context.intern_child(owner, kind, name, 0).unwrap();
    let primary = child(provider_root, DefinitionKind::Trait, "Primary");
    let project = child(provider_root, DefinitionKind::Trait, "Project");
    let item = |owner| child(owner, DefinitionKind::AssociatedType, "Item");
    let nominal = |declaration| NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let token = Ty::Struct(nominal(child(
        provider_root,
        DefinitionKind::Struct,
        "Token",
    )));
    let anchor = Ty::Struct(nominal(child(
        bridge_root,
        DefinitionKind::Struct,
        "Anchor",
    )));
    let function = |name: &str, implementation, return_type| FnDecl {
        name: name.into(),
        implementation,
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![],
        return_type,
    };
    let inspect = child(bridge_root, DefinitionKind::Function, "inspect");
    let value = child(bridge_root, DefinitionKind::Function, "value");
    let inspect_parameter = GenericParam {
        owner: inspect,
        position: 0,
    };
    let mut inspect_signature = function(
        "inspect",
        CallableImplementation::Native(inspect),
        Ty::Builtin(BuiltinType::Unit),
    );
    inspect_signature.bounds.push(GenericBound {
        ty: inspect_parameter.as_type(),
        constraints: vec![NominalTy {
            associated_types: [(item(primary), token.clone())].into(),
            ..nominal(primary)
        }],
    });
    inspect_signature.generic_params.push(inspect_parameter);

    let mut module = ModuleDecl::new(bridge.clone());
    module.dependencies.insert(provider.clone());
    module.functions.extend([
        inspect_signature,
        function(
            "value",
            CallableImplementation::Native(value),
            Ty::Builtin(BuiltinType::I32),
        ),
    ]);
    module.types.push(TypeDef {
        name: "Anchor".into(),
        kind: TypeDefKind::Struct,
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    });
    let parameter = GenericParam {
        owner: child(bridge_root, DefinitionKind::Impl, ""),
        position: 0,
    };
    module.implementations.push(ImplDecl {
        trait_type: Some(NominalTy {
            arguments: vec![parameter.as_type()],
            associated_types: [(item(project), Ty::Builtin(BuiltinType::I32))].into(),
            ..nominal(project)
        }),
        generic_params: vec![parameter],
        bounds: vec![],
        for_type: anchor.clone(),
        methods: vec![],
    });
    let owner = context
        .intern_child(bridge_root, DefinitionKind::Impl, "", 1)
        .unwrap();
    module.implementations.push(ImplDecl {
        trait_type: None,
        generic_params: vec![],
        bounds: vec![],
        for_type: anchor.clone(),
        methods: vec![function(
            "pick",
            CallableImplementation::Script,
            Ty::Projection {
                receiver: Box::new(anchor),
                interface: Box::new(NominalTy {
                    arguments: vec![token],
                    ..nominal(project)
                }),
                member: item(project),
                arguments: vec![],
            },
        )],
    });
    module.script_bodies.insert(
        child(owner, DefinitionKind::Method, "pick"),
        ScriptExpr::Call {
            callee: Box::new(ScriptExpr::Definition(value)),
            type_arguments: vec![],
            arguments: vec![],
        },
    );

    let cancel = Default::default();
    let definitions = module.collect_definitions(&context).unwrap();
    let registration = DefinitionMetadata::checked(definitions, module, &cancel).unwrap();
    let mut db = AnalysisDatabase::default();
    db.set_native_modules(vec![Arc::new(registration)]);
    let mut sources = SourceDatabase::default();
    let path = "exact-member-provider.kgr";
    sources.bind_module(path, provider).unwrap();
    let text = include_str!("../../../../tests/fixtures/native/exact-member-provider.kgr");
    let source = sources.set(path, text.into(), SourceLayer::Base).unwrap();

    for stale in [false, true] {
        if stale {
            sources
                .set(
                    path,
                    text.replacen("struct Token", "struct Token<T>", 1),
                    SourceLayer::Overlay,
                )
                .unwrap();
        }
        let snapshot = db.snapshot(sources.snapshot(), &cancel).unwrap();
        assert!(
            snapshot
                .file(source)
                .unwrap()
                .result()
                .diagnostics()
                .is_empty()
        );
        let native = snapshot
            .files()
            .find(|file| file.source().module_identity() == &bridge)
            .unwrap();
        let signatures = native.signatures();
        let function = |name| {
            signatures
                .facts()
                .functions()
                .iter()
                .find(|function| function.name == name)
                .unwrap()
        };
        let inspect = function("inspect");
        let pick = function("pick");
        let diagnostics = signatures.diagnostics();
        if stale {
            assert!(inspect.bounds.values().all(Vec::is_empty));
            assert!(pick.return_type.is_unresolved());
            assert!(diagnostics.iter().any(|error| matches!(&error.kind,
                DiagnosticKind::UnknownTypeAnnotation { type_name } if type_name == "shape::provider::Token"
            )), "{diagnostics:?}");
            assert!(diagnostics.iter().any(|error| matches!(&error.kind,
                DiagnosticKind::UnknownType { function_name, position: TypePosition::Return, .. } if function_name == "pick"
            )), "{diagnostics:?}");
            assert!(matches!(
                snapshot.check_program(native.source().id(), &cancel),
                Err(ProgramCheckError::Diagnostics(_))
            ));
        } else {
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
            assert_eq!(pick.return_type, TypeId::Builtin(BuiltinType::I32));
            let [bound] = inspect.bounds.values().next().unwrap().as_slice() else {
                panic!("expected the checked Primary bound");
            };
            let mut outputs = bound.associated_types.values();
            let Some(TypeId::Struct(token)) = outputs.next() else {
                panic!("expected the exact Token output");
            };
            assert!(outputs.next().is_none());
            assert_eq!(
                native
                    .definitions()
                    .resolve(token.declaration)
                    .unwrap()
                    .last()
                    .unwrap()
                    .name,
                "Token"
            );
            snapshot
                .check_program(native.source().id(), &cancel)
                .unwrap();
        }
    }
}
