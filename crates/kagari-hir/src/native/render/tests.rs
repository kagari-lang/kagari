use super::*;
use crate::tests::standard::standard_modules;
use crate::{
    analysis::{AnalysisDatabase, declarations::DeclarationSnapshot, error::AnalysisError},
    imports::{
        DirectiveResolution, ResolvedTarget,
        environment::{ImportEnvironment, ModuleScope},
    },
    native::adoption::adopt,
    types::TypeId,
};
use kagari_common::identity::{DefinitionPath, ModuleIdentity, PackageDependency, PackageId};
use kagari_common::{cancellation::CancellationToken, identity::map::DefinitionContext};
use kagari_source::source::SourceFile;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_syntax::{
    ast::visit::NodeRef,
    parser::{ParseOptions, parse},
};
use kagari_types::declaration::{
    Param, TraitDef, TypeDef, VariantDef,
    names::{ExportName, NameNamespace},
};

fn package<'a>(
    id: &PackageId,
    modules: Vec<&'a DefinitionMetadata<ModuleDecl>>,
    dependencies: Vec<PackageDependency>,
) -> DeclarationPackage<'a> {
    DeclarationPackage::new(id.clone(), dependencies, modules)
}

#[test]
fn independent_signature_binds_the_importers_name_and_rejects_a_reselected_kind() {
    use kagari_runtime::native::types::TypeRef;
    use kagari_types::declaration::host::{
        HostCallPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
    };
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity {
        package: PackageId("inventory".into()),
        path: vec!["api".into()],
    };
    let shop = ModuleIdentity {
        package: PackageId("shop".into()),
        path: vec![],
    };
    let inventory = |kind| {
        let context = DefinitionContext::new().unwrap();
        let mut module = ModuleDecl::new(owner.clone());
        module.package_alias = Some("producer".into());
        module.types.push(TypeDef {
            name: "Token".into(),
            kind,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        });
        DefinitionMetadata::checked(
            module.collect_definitions(&context).unwrap(),
            module,
            &cancel,
        )
        .unwrap()
    };
    let original = inventory(TypeDefKind::Struct);
    let context = DefinitionContext::new().unwrap();
    let token = TypeRef::from_module(&original, "Token")
        .unwrap()
        .apply([])
        .unwrap();
    let root = context.intern_root(&shop).unwrap();
    let id = context
        .intern_child(root, DefinitionKind::Function, "get", 0)
        .unwrap();
    let mut module = ModuleDecl::new(shop.clone());
    module.functions.push(FnDecl {
        name: "get".into(),
        implementation: CallableImplementation::Native(id),
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![],
        return_type: token.in_context(&context).unwrap().into_records(),
    });
    let shop_record = DefinitionMetadata::checked(
        module.collect_definitions(&context).unwrap(),
        module,
        &cancel,
    )
    .unwrap();
    let batch = |selected: &DefinitionMetadata<ModuleDecl>, dependencies| {
        DeclarationExport::assemble(
            &[
                package(&owner.package, vec![selected], vec![]),
                package(&shop.package, vec![&shop_record], dependencies),
            ],
            &cancel,
        )
    };
    let names = || {
        vec![PackageDependency {
            name: "items".into(),
            target: owner.package.clone(),
        }]
    };
    let view = batch(&original, names())
        .unwrap()
        .render(&shop, &cancel)
        .unwrap();
    assert!(
        view.text.contains("use items::api as __kagari_export_0;"),
        "{}",
        view.text
    );
    assert!(view.text.contains("-> __kagari_export_0::Token"));
    assert!(
        batch(&original, vec![])
            .unwrap()
            .render(&shop, &cancel)
            .unwrap_err()
            .0
            .contains("no dependency name")
    );
    let replacement = inventory(TypeDefKind::Enum);
    assert!(
        batch(&replacement, names())
            .err()
            .unwrap()
            .0
            .contains("signature does not match")
    );
    let mut db = AnalysisDatabase::default();
    let host = inventory(TypeDefKind::Host(HostTypePolicy {
        ownership: HostTypeOwnership::Opaque,
        reflection: HostReflectionPolicy::Hidden,
        path_access: PathAccess::None,
    }));
    let mut consumer = shop_record.records().clone();
    consumer.functions[0].host_policy = Some(HostCallPolicy {
        passing: vec![],
        effects: Default::default(),
    });
    consumer.functions[0].return_type = TypeRef::from_module(&host, "Token")
        .unwrap()
        .apply([])
        .unwrap()
        .in_context(&context)
        .unwrap()
        .into_records();
    let consumer =
        Arc::new(DefinitionMetadata::checked(context.snapshot(), consumer, &cancel).unwrap());
    let mut sources = SourceDatabase::default();
    sources.bind_module("inventory.kgr", owner.clone()).unwrap();
    sources
        .set(
            "inventory.kgr",
            "pub native host type Token;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    db.set_native_modules(vec![consumer.clone()]);
    let accepted = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let file = accepted
        .files()
        .find(|f| f.source().module_identity() == &shop)
        .unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    sources
        .set(
            "inventory.kgr",
            "pub struct Token {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    assert!(
        matches!(db.declarations(sources.snapshot(), &cancel), Err(AnalysisError::NativeApi(e)) if e.0.contains("signature does not match"))
    );
    let docs = sources.snapshot().files().cloned().collect::<Vec<_>>();
    assert!(
        declaration_source_with_core(&consumer, &[], &docs)
            .unwrap_err()
            .0
            .contains("signature does not match")
    );
    let shop_record = Arc::new(shop_record);
    db.set_native_modules(vec![shop_record.clone()]);
    db.declarations(sources.snapshot(), &cancel).unwrap();
    sources
        .set(
            "inventory.kgr",
            "pub native host type Token;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    assert!(
        matches!(db.declarations(sources.snapshot(), &cancel), Err(AnalysisError::NativeApi(e)) if e.0.contains("signature does not match"))
    );
    db.set_native_modules(vec![Arc::new(replacement), shop_record]);
    assert!(
        matches!(db.declarations(Default::default(), &cancel), Err(AnalysisError::NativeApi(e)) if e.0.contains("signature does not match"))
    );
}

#[test]
fn batch_export_replays_single_split_and_dual_namespace_bindings() {
    use NameNamespace::{Type, Value};

    let cancel = CancellationToken::default();
    let library = ModuleIdentity {
        package: PackageId("contracts".into()),
        path: vec![],
    };
    let helpers = ModuleIdentity {
        path: vec!["helpers".into()],
        ..library.clone()
    };
    let declaration = |module: &ModuleIdentity, context: &DefinitionContext, kind, name: &str| {
        context
            .intern_child(context.intern_root(module).unwrap(), kind, name, 0)
            .unwrap()
    };
    let checked = |module: ModuleDecl, context: &DefinitionContext| {
        let definitions = module.collect_definitions(context).unwrap();
        DefinitionMetadata::checked(definitions, module, &cancel).unwrap()
    };
    let function = |module: &ModuleIdentity, context: &DefinitionContext, name: &str| FnDecl {
        name: name.into(),
        implementation: CallableImplementation::Native(declaration(
            module,
            context,
            DefinitionKind::Function,
            name,
        )),
        method_policy: Default::default(),
        host_policy: None,
        generic_params: vec![],
        bounds: vec![],
        params: vec![],
        return_type: Ty::Builtin(BuiltinType::I32),
    };
    let structure = |name: &str| TypeDef {
        name: name.into(),
        kind: TypeDefKind::Struct,
        generic_params: vec![],
        bounds: vec![],
        fields: vec![],
        variants: vec![],
    };
    let helper_context = DefinitionContext::new().unwrap();
    let mut helper = ModuleDecl::new(helpers.clone());
    helper
        .functions
        .push(function(&helpers, &helper_context, "compute"));
    let helper = checked(helper, &helper_context);

    let library_context = DefinitionContext::new().unwrap();
    let mut owner = ModuleDecl::new(library.clone());
    owner.package_alias = Some("producer_name".into());
    owner.types.extend([
        structure("Token"),
        structure("Dual"),
        structure("Cross"),
        structure("Promoted"),
        structure("Restricted"),
    ]);
    owner.types.push(TypeDef {
        kind: TypeDefKind::Enum,
        variants: vec![VariantDef {
            name: "Promoted".into(),
            payload: vec![],
            reports_failure: false,
            shape: Default::default(),
        }],
        ..structure("Mode")
    });
    owner.variant_exports.insert("Mode".into());
    for name in ["Dual", "Restricted"] {
        owner
            .functions
            .push(function(&library, &library_context, name));
    }
    owner.private_functions.insert(declaration(
        &library,
        &library_context,
        DefinitionKind::Function,
        "Restricted",
    ));
    owner.exports.insert(
        ExportName::new(Value, "Cross"),
        declaration(
            &helpers,
            &library_context,
            DefinitionKind::Function,
            "compute",
        ),
    );
    owner.exports.insert(
        ExportName::new(Type, "Local"),
        declaration(&library, &library_context, DefinitionKind::Struct, "Token"),
    );
    let owner = checked(owner, &library_context);

    let context = DefinitionContext::new().unwrap();
    let provider = |kind, name| declaration(&library, &context, kind, name);
    let token = provider(DefinitionKind::Struct, "Token");
    let dual_type = provider(DefinitionKind::Struct, "Dual");
    let dual_value = provider(DefinitionKind::Function, "Dual");
    let cross = provider(DefinitionKind::Struct, "Cross");
    let promoted = provider(DefinitionKind::Struct, "Promoted");
    let mode = provider(DefinitionKind::Enum, "Mode");
    let variant = context
        .intern_child(mode, DefinitionKind::Variant, "Promoted", 0)
        .unwrap();
    let restricted = provider(DefinitionKind::Struct, "Restricted");
    let compute = declaration(&helpers, &context, DefinitionKind::Function, "compute");
    let facade = |name: &str, requests: &[(NameNamespace, DefinitionId)]| {
        let mut module = ModuleDecl::new(ModuleIdentity {
            package: PackageId("app".into()),
            path: (!name.is_empty())
                .then(|| name.into())
                .into_iter()
                .collect(),
        });
        module.exports = requests
            .iter()
            .map(|(ns, id)| (ExportName::new(*ns, "Selected"), *id))
            .collect();
        checked(module, &context)
    };
    let cases = [
        (facade("", &[(Type, token)]), &["items::Token"][..]),
        (
            facade("value_only", &[(Value, compute)]),
            &["items::helpers::compute"][..],
        ),
        (
            facade("dual", &[(Type, dual_type), (Value, dual_value)]),
            &["items::Dual"][..],
        ),
        (
            facade("cross", &[(Type, cross), (Value, compute)]),
            &["items::Cross"][..],
        ),
        (
            facade("split", &[(Type, token), (Value, compute)]),
            &["items::Token", "items::helpers::compute"][..],
        ),
        (
            facade("promoted", &[(Type, promoted), (Value, variant)]),
            &["items::Promoted"][..],
        ),
    ];
    let batch = |library_modules, facades| {
        DeclarationExport::assemble(
            &[
                package(&library.package, library_modules, vec![]),
                package(
                    &PackageId("app".into()),
                    facades,
                    vec![PackageDependency {
                        name: "items".into(),
                        target: library.package.clone(),
                    }],
                ),
            ],
            &cancel,
        )
    };
    let exports = batch(
        vec![&owner, &helper],
        cases.iter().map(|(m, _)| m).collect(),
    )
    .unwrap();
    let capture = |path: &str,
                   metadata: &DefinitionMetadata<ModuleDecl>,
                   view: DeclarationSource| CapturedSource {
        key: path.into(),
        display_name: path.into(),
        module: metadata.records().identity.clone(),
        text: view.text,
    };
    let library_view = exports.render(&library, &cancel).unwrap();
    assert!(library_view.text.contains("pub use self::Token as Local;"));
    assert!(
        library_view
            .text
            .contains("pub use crate::helpers::compute as Cross;")
    );
    let mut captured = vec![
        capture("exports/contracts.kgr", &owner, library_view),
        capture(
            "exports/contracts/helpers.kgr",
            &helper,
            exports.render(&helpers, &cancel).unwrap(),
        ),
    ];
    for (index, (metadata, paths)) in cases.iter().enumerate() {
        let view = exports
            .render(&metadata.records().identity, &cancel)
            .unwrap();
        assert_eq!(
            view.text
                .lines()
                .filter(|line| line.starts_with("pub use "))
                .collect::<Vec<_>>(),
            paths
                .iter()
                .map(|path| format!("pub use {path} as Selected;"))
                .collect::<Vec<_>>(),
        );
        captured.push(capture(
            &format!("exports/facade-{index}.kgr"),
            metadata,
            view,
        ));
    }
    let packages = PackageEnvironment::new(
        [
            (library.package.clone(), PackageScope::default()),
            (
                PackageId("app".into()),
                PackageScope {
                    dependency_aliases: [("items".into(), library.package.clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let source = SourceDatabase::default()
        .replace_captured(captured, packages, &cancel)
        .unwrap();
    let offline = AnalysisDatabase::default()
        .declarations(source, &cancel)
        .unwrap();
    for (metadata, _) in &cases {
        let expected = metadata
            .records()
            .exports
            .iter()
            .map(|(key, id)| {
                (
                    key.namespace,
                    metadata.definitions().resolve(*id).unwrap().to_path(),
                )
            })
            .collect();
        assert_eq!(selected(&offline, &metadata.records().identity), expected);
    }

    let wrong_kind = provider(DefinitionKind::Trait, "Token");
    for (requests, reason) in [
        (vec![(Type, cross), (Value, dual_value)], "would bind Value"),
        (vec![(Type, promoted)], "would bind Value"),
        (vec![(Value, dual_value)], "would bind Type"),
        (
            vec![(Type, restricted)],
            "Value declaration \"Restricted\" is private",
        ),
        (
            vec![(Type, wrong_kind)],
            "does not name the requested Type declaration",
        ),
    ] {
        let metadata = facade("rejected", &requests);
        let negative = DeclarationExport::assemble(
            &[
                package(&library.package, vec![&owner, &helper], vec![]),
                package(
                    &metadata.records().identity.package,
                    vec![&metadata],
                    vec![PackageDependency {
                        name: "items".into(),
                        target: library.package.clone(),
                    }],
                ),
            ],
            &cancel,
        )
        .unwrap();
        let error = negative
            .render(&metadata.records().identity, &cancel)
            .unwrap_err();
        assert!(error.0.contains(reason), "{error}");
    }

    // An installed descendant creates a namespace even without an explicit module at the leaf.
    let nested = ModuleIdentity {
        path: vec!["Token".into(), "nested".into()],
        ..library.clone()
    };
    let child = checked(ModuleDecl::new(nested.clone()), &context);
    let negative = DeclarationExport::assemble(
        &[
            package(&library.package, vec![&owner, &child], vec![]),
            package(
                &cases[0].0.records().identity.package,
                vec![&cases[0].0],
                vec![PackageDependency {
                    name: "items".into(),
                    target: library.package.clone(),
                }],
            ),
        ],
        &cancel,
    )
    .unwrap();
    let error = negative
        .render(&cases[0].0.records().identity, &cancel)
        .unwrap_err();
    assert!(
        error.0.contains("conflicts with a known module namespace"),
        "{error}"
    );
}

#[test]
fn native_views_preserve_canonical_text_and_scoped_navigation() {
    let left = standard_modules();
    let cancel = CancellationToken::default();
    let context = DefinitionContext::new().unwrap();
    // Catalog projections share one sealed scope; import explicitly to test another scope.
    let right = adopt(&left, &context, &cancel).unwrap();
    assert_ne!(left[0].definitions().id(), right[0].definitions().id());
    for (left_module, right_module) in left.iter().zip(&right) {
        let left_source = declaration_source(left_module, &left).unwrap();
        let right_source = declaration_source(right_module, &right).unwrap();
        assert_eq!(left_source.text, right_source.text);
        let source = SourceFile::new("fixtures/native/preview.kgr", &left_source.text);
        let parsed = parse(&source, ParseOptions::default(), &Default::default()).unwrap();
        assert!(
            parsed.diagnostics().is_empty(),
            "{:?}",
            parsed.diagnostics()
        );
        let module = parsed.module();
        let mut actual = NodeRef::ModuleBody(module.body())
            .descendants()
            .filter_map(|node| match node {
                NodeRef::FnDef(function) => Some((
                    function.name_text().unwrap(),
                    function.is_native(),
                    function.body().is_some(),
                )),
                NodeRef::MethodDef(function) => Some((
                    function.name_text().unwrap(),
                    function.is_native(),
                    function.body().is_some(),
                )),
                _ => None,
            })
            .collect::<Vec<_>>();
        let records = left_module.records();
        for ty in &records.types {
            let id = records
                .definition(
                    ty.kind.definition_kind(),
                    &ty.name,
                    left_module.definitions(),
                )
                .unwrap();
            let site = &left_source.sites[&id];
            assert_eq!(
                &left_source.text[site.name_span.start..site.name_span.end],
                ty.name
            );
            let header = &left_source.text[site.span.start..site.name_span.start];
            assert_eq!(
                header == "pub native host type ",
                matches!(ty.kind, TypeDefKind::Host(_))
            );
        }
        let mut expected = records
            .functions
            .iter()
            .chain(records.traits.iter().flat_map(|item| &item.methods))
            .chain(
                records
                    .implementations
                    .iter()
                    .flat_map(|item| &item.methods),
            )
            .map(|function| {
                (
                    function.name.clone(),
                    matches!(function.implementation, CallableImplementation::Native(_)),
                    matches!(function.implementation, CallableImplementation::Script),
                )
            })
            .collect::<Vec<_>>();
        actual.sort();
        expected.sort();
        assert_eq!(
            actual, expected,
            "Script definitions must retain their ordinary bodies"
        );
        let sites = |source: &DeclarationSource| {
            source
                .sites
                .iter()
                .map(|(id, site)| {
                    let path = source.definitions.resolve(*id).unwrap().to_path();
                    let name = &source.text[site.name_span.start..site.name_span.end];
                    assert!(!name.is_empty());
                    (
                        path,
                        (
                            site.span,
                            site.name_span,
                            site.generics.clone(),
                            site.parameters.clone(),
                            site.bounds
                                .iter()
                                .map(|bound| (bound.target, bound.constraints.clone()))
                                .collect::<Vec<_>>(),
                        ),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(sites(&left_source), sites(&right_source));
    }
}

#[test]
fn native_view_retains_its_prefix_and_rejects_missing_implicit_names() {
    let cancel = CancellationToken::default();
    let context = DefinitionContext::new().unwrap();
    let providers = standard_modules();
    let original = providers
        .iter()
        .find(|provider| !provider.records().functions.is_empty())
        .unwrap();
    let imported = original.import_into(&context, &cancel).unwrap();
    let definitions = imported.records().collect_definitions(&context).unwrap();
    let imported =
        DefinitionMetadata::checked(definitions, imported.into_records(), &cancel).unwrap();
    let source = declaration_source(&imported, &providers).unwrap();
    let root = context
        .intern_root(&ModuleIdentity::single_file("later"))
        .unwrap();
    assert!(source.definitions.resolve(root).is_err());
    assert!(
        source
            .sites
            .keys()
            .all(|id| source.definitions.resolve(*id).is_ok())
    );
    let mut records = imported.records().clone();
    records.functions[0].name = "absent_registered_name".into();
    let malformed =
        DefinitionMetadata::checked(imported.definitions().clone(), records, &cancel).unwrap();
    assert!(declaration_source(&malformed, &providers).is_err());
}

fn bounded_registration(identity: ModuleIdentity) -> DefinitionMetadata<ModuleDecl> {
    let cancel = Default::default();
    let context = DefinitionContext::new().unwrap();
    let mut module = ModuleDecl::new(identity);
    let root = context.intern_root(&module.identity).unwrap();
    let child = |parent, kind, name| context.intern_child(parent, kind, name, 0).unwrap();
    let parameter = |owner| GenericParam { owner, position: 0 };
    let nominal = |declaration| NominalTy {
        declaration,
        arguments: vec![],
        associated_types: Default::default(),
    };
    let marker = child(root, DefinitionKind::Trait, "Marker");
    let bound = |owner| GenericBound {
        ty: parameter(owner).as_type(),
        constraints: vec![nominal(marker)],
    };
    for (name, kind, bounded) in [
        ("T", TypeDefKind::Struct, false),
        ("Player", TypeDefKind::Struct, false),
        ("Wrap", TypeDefKind::Struct, true),
        ("Choice", TypeDefKind::Enum, true),
    ] {
        let id = child(root, kind.definition_kind(), name);
        module.types.push(TypeDef {
            name: name.into(),
            kind,
            generic_params: bounded.then(|| parameter(id)).into_iter().collect(),
            bounds: bounded.then(|| bound(id)).into_iter().collect(),
            fields: vec![],
            variants: if kind == TypeDefKind::Enum {
                vec![VariantDef {
                    name: "Item".into(),
                    payload: vec![parameter(id).as_type()],
                    reports_failure: false,
                    shape: Default::default(),
                }]
            } else {
                vec![]
            },
        });
    }
    let local_ty = |name| Ty::Struct(nominal(child(root, DefinitionKind::Struct, name)));
    let param = |name: &str, ty| Param {
        name: name.into(),
        ty,
        mutable: false,
    };
    let pick = child(root, DefinitionKind::Function, "pick");
    module.functions.push(FnDecl {
        name: "pick".into(),
        implementation: CallableImplementation::Native(pick),
        generic_params: vec![parameter(pick)],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![
            param("obj", local_ty("T")),
            param("value", parameter(pick).as_type()),
            param("player", local_ty("Player")),
        ],
        return_type: local_ty("T"),
    });
    let contract = child(root, DefinitionKind::Trait, "Contract");
    let method = child(contract, DefinitionKind::Method, "check");
    let marker_contract = TraitDef {
        name: "Marker".into(),
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        methods: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        conversion_adapter: None,
    };
    module.traits.push(TraitDef {
        name: "Contract".into(),
        generic_params: vec![parameter(contract)],
        bounds: vec![bound(contract)],
        supertraits: vec![nominal(marker)],
        methods: vec![FnDecl {
            name: "check".into(),
            implementation: CallableImplementation::Required,
            generic_params: vec![parameter(method)],
            bounds: vec![],
            params: vec![
                param("obj", local_ty("T")),
                param("outer", parameter(contract).as_type()),
                param("inner", parameter(method).as_type()),
            ],
            return_type: local_ty("T"),
            method_policy: Default::default(),
            host_policy: None,
        }],
        ..marker_contract.clone()
    });
    module.traits.push(marker_contract);
    let definitions = module.collect_definitions(&context).unwrap();
    DefinitionMetadata::checked(definitions, module, &cancel).unwrap()
}

#[test]
fn registration_and_export_distinguish_self_type_from_reserved_nominal_name() {
    let cancel = CancellationToken::default();
    let context = DefinitionContext::new().unwrap();
    let metadata = bounded_registration(ModuleIdentity::single_file("factory"))
        .import_into(&context, &cancel)
        .unwrap();
    let mut module = metadata.into_records();
    let root = context.intern_root(&module.identity).unwrap();
    let contract = context
        .intern_child(root, DefinitionKind::Trait, "Contract", 0)
        .unwrap();
    module.traits[0].methods[0].return_type = Ty::SelfType(contract);
    let definitions = module.collect_definitions(&context).unwrap();
    module.validate(&|_| None, &definitions).unwrap();
    let valid = DefinitionMetadata::checked(definitions, module, &cancel).unwrap();
    let export = |module: &DefinitionMetadata<ModuleDecl>| {
        DeclarationExport::assemble(
            &[package(
                &module.records().identity.package,
                vec![module],
                vec![],
            )],
            &cancel,
        )?
        .render(&module.records().identity, &cancel)
    };
    assert!(export(&valid).unwrap().text.contains(") -> Self;"));

    let mut module = valid.into_records();
    let nominal = context
        .intern_child(root, DefinitionKind::Struct, "Self", 0)
        .unwrap();
    module.types.push(TypeDef {
        name: "Self".into(),
        ..module.types[0].clone()
    });
    module.traits[0].methods[0].return_type = Ty::Struct(NominalTy {
        declaration: nominal,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    });
    let definitions = module.collect_definitions(&context).unwrap();
    let invalid = DefinitionMetadata::checked(definitions, module, &cancel).unwrap();
    for error in [
        invalid
            .records()
            .validate(&|_| None, invalid.definitions())
            .unwrap_err(),
        export(&invalid).unwrap_err(),
    ] {
        assert!(
            error.0.contains("invalid declaration identifier \"Self\""),
            "{error}"
        );
    }
}

#[test]
fn publication_preserves_lexical_binders_and_header_predicates() {
    let cancel = Default::default();
    let owner = |path: &str| ModuleIdentity {
        package: PackageId("binders".into()),
        path: vec![path.into()],
    };
    let module = Arc::new(bounded_registration(owner("api")));
    let mut db = AnalysisDatabase::default();
    db.set_native_modules(vec![module.clone()]);
    let mut sources = SourceDatabase::default();
    sources.bind_module("client", owner("client")).unwrap();
    sources
        .set(
            "client",
            include_str!("../../../tests/fixtures/native/render-binder-client.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let structured = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let published = structured.declaration_snapshot();
    let document = published.render_native_document(&module, &cancel).unwrap();
    assert!(
        document
            .text
            .contains("pick<T>(obj: self::T, value: T, player: Player) -> self::T"),
        "{}",
        document.text
    );
    assert!(
        document
            .text
            .contains("check<M>(obj: self::T, outer: T, inner: M) -> self::T"),
        "{}",
        document.text
    );
    let mut offline = AnalysisDatabase::default();
    offline.set_import_environment(published.import_environment().clone());
    let path = "exports/binders/api.kgr";
    sources.bind_module(path, owner("api")).unwrap();
    sources.set(path, document.text, SourceLayer::Base).unwrap();
    for snapshot in [
        structured,
        offline.snapshot(sources.snapshot(), &cancel).unwrap(),
    ] {
        for file in snapshot
            .files()
            .filter(|f| f.source().module_identity().package == owner("api").package)
        {
            assert!(
                file.result().diagnostics().is_empty(),
                "{:?}",
                file.result().diagnostics()
            );
        }
        let api = snapshot
            .files()
            .find(|f| f.source().module_identity() == &owner("api"))
            .unwrap();
        let definitions = api.definitions();
        let root = definitions.lookup_root(&owner("api")).unwrap();
        let id = |kind, name| definitions.lookup_child(root, kind, name, 0).unwrap();
        for (kind, name) in [
            (DefinitionKind::Trait, "Contract"),
            (DefinitionKind::Struct, "Wrap"),
            (DefinitionKind::Enum, "Choice"),
        ] {
            let owner = id(kind, name);
            let bounds = api.signatures().facts().type_bounds(&owner).unwrap();
            assert_eq!(bounds.len(), 1, "{name}");
            let (TypeId::Generic(parameter), required) = bounds.iter().next().unwrap() else {
                panic!("expected a binder predicate for {name}")
            };
            assert_eq!((parameter.owner, parameter.position), (owner, 0));
            assert_eq!(required.len(), 1);
            assert_eq!(required[0].declaration, id(DefinitionKind::Trait, "Marker"));
        }
    }
}

/// Independent oracle: read the canonical owner from each resolved source unit,
/// not the path text or any correspondence retained by the renderer.
fn selected(
    snapshot: &DeclarationSnapshot,
    importer: &ModuleIdentity,
) -> BTreeMap<NameNamespace, DefinitionPath> {
    let file = snapshot
        .files()
        .find(|f| f.source().module_identity() == importer)
        .unwrap();
    assert!(file.diagnostics().is_empty(), "{:?}", file.diagnostics());
    let mut result = BTreeMap::new();
    for directive in &file.names().imports.directives {
        let DirectiveResolution::Named(outcomes) = directive.resolution else {
            panic!("expected a named export")
        };
        for (category, outcome) in outcomes.iter() {
            if let Some(target @ ResolvedTarget::Source(source)) = outcome.target() {
                let declarations = snapshot.file(source.unit.file).unwrap().declarations();
                let id = declarations
                    .definition(target.resolved(Some(&source.unit)))
                    .unwrap();
                assert!(
                    result
                        .insert(
                            category,
                            declarations.definitions().resolve(*id).unwrap().to_path()
                        )
                        .is_none()
                );
            }
        }
    }
    result
}

#[test]
fn publication_resolves_token_by_importer_and_preserves_both_namespace_slots() {
    let cancel = Default::default();
    let owner = |name: &str| ModuleIdentity {
        package: PackageId(name.into()),
        path: vec![],
    };
    let left = owner("left");
    let right = owner("right");
    let context = DefinitionContext::new().unwrap();
    let token = |owner| {
        context
            .intern_child(
                context.intern_root(owner).unwrap(),
                DefinitionKind::Struct,
                "Token",
                0,
            )
            .unwrap()
    };
    let kind = context
        .intern_child(
            context.intern_root(&left).unwrap(),
            DefinitionKind::Enum,
            "Kind",
            0,
        )
        .unwrap();
    let variant = context
        .intern_child(kind, DefinitionKind::Variant, "Token", 0)
        .unwrap();
    let registration = |name: &str, ty, value: bool| {
        let mut module = ModuleDecl::new(ModuleIdentity {
            package: PackageId("app".into()),
            path: vec![name.into()],
        });
        if let Some(ty) = ty {
            module
                .exports
                .insert(ExportName::new(NameNamespace::Type, "Selected"), ty);
        }
        if value {
            module
                .exports
                .insert(ExportName::new(NameNamespace::Value, "Selected"), variant);
        }
        let defs = module.collect_definitions(&context).unwrap();
        Arc::new(DefinitionMetadata::checked(defs, module, &cancel).unwrap())
    };
    let dual = registration("dual", Some(token(&left)), true);
    let split = registration("split", Some(token(&right)), true);
    let type_only = registration("type_only", Some(token(&left)), false);
    let variant_only = registration("variant_only", None, true);
    let capture = |owner: &ModuleIdentity, text: &str| CapturedSource {
        key: owner.to_string(),
        display_name: owner.to_string(),
        module: owner.clone(),
        text: text.into(),
    };
    let owners = || {
        vec![
            capture(
                &left,
                include_str!("../../../tests/fixtures/native/token_namespaces.kgr"),
            ),
            capture(&right, "pub struct Token {}"),
            capture(&owner("app"), ""),
        ]
    };
    let mut sources = SourceDatabase::default();
    let package_scope = |lib: &ModuleIdentity, alt: &ModuleIdentity| PackageScope {
        dependency_aliases: [
            ("lib".into(), lib.package.clone()),
            ("alt".into(), alt.package.clone()),
        ]
        .into(),
        ..Default::default()
    };
    let environment = |app| {
        PackageEnvironment::new(
            [
                (left.package.clone(), Default::default()),
                (right.package.clone(), Default::default()),
                (PackageId("app".into()), app),
            ]
            .into(),
        )
        .unwrap()
    };
    let previous = sources
        .replace_captured(owners(), environment(package_scope(&right, &left)), &cancel)
        .unwrap();
    let packages = environment(package_scope(&left, &right));
    let source = sources
        .replace_captured(owners(), packages.clone(), &cancel)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    db.set_native_modules(vec![dual.clone(), split.clone()]);
    let previous = db.declarations(previous, &cancel).unwrap();
    let first = db.declarations(source.clone(), &cancel).unwrap();
    assert!(
        previous
            .render_native_document(&split, &cancel)
            .unwrap()
            .text
            .contains("pub use lib::Token as Selected;")
    );
    let explicit = ModuleScope {
        packages: package_scope(&right, &left),
        ..Default::default()
    };
    db.set_import_environment(ImportEnvironment {
        modules: [(split.records().identity.clone(), explicit)].into(),
    });
    let snapshot = db.declarations(source.clone(), &cancel).unwrap();
    let mut inputs = owners();
    assert!(
        first
            .render_native_document(&split, &cancel)
            .unwrap()
            .text
            .contains("pub use alt::Token as Selected;")
    );
    for (module, lines) in [
        (&dual, vec!["pub use lib::Token as Selected;"]),
        (
            &split,
            vec![
                "pub use lib::Token as Selected;",
                "pub use alt::Kind::Token as Selected;",
            ],
        ),
    ] {
        let view = snapshot.render_native_document(module, &cancel).unwrap();
        assert_eq!(
            view.text
                .lines()
                .filter(|l| l.starts_with("pub use"))
                .collect::<Vec<_>>(),
            lines
        );
        inputs.push(capture(&module.records().identity, &view.text));
    }
    db.set_native_modules(vec![type_only.clone()]);
    db.set_import_environment(Default::default());
    let rejected = db.declarations(source, &cancel).unwrap();
    let standalone = |module: &DefinitionMetadata<ModuleDecl>, cancel: &CancellationToken| {
        DeclarationExport::assemble(
            &[package(
                &module.records().identity.package,
                vec![module],
                vec![PackageDependency {
                    name: "left".into(),
                    target: left.package.clone(),
                }],
            )],
            cancel,
        )?
        .render(&module.records().identity, cancel)
    };
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        rejected.render_native_document(&type_only, &stopped),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(
        standalone(&type_only, &stopped).unwrap_err().0,
        "native declaration rendering cancelled"
    );
    let insufficient = standalone(&type_only, &cancel).unwrap_err();
    assert!(
        insufficient
            .0
            .contains("insufficient namespace information for pub use as \"Selected\" (Type)"),
        "{insufficient}"
    );
    let error = rejected
        .render_native_document(&type_only, &cancel)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot express export Type Selected"),
        "{error}"
    );
    // Zero registrations and no namespace attachments. Check the emitted leaves
    // themselves, including the one leaf which really exports two identities.
    let mut offline = AnalysisDatabase::default();
    offline.set_import_environment(snapshot.import_environment().clone());
    let docs = sources
        .replace_captured(inputs, packages.clone(), &cancel)
        .unwrap();
    let editor = offline.declarations(docs, &cancel).unwrap();
    for module in [&dual, &split] {
        let expected = module
            .records()
            .exports
            .iter()
            .map(|(name, id)| {
                (
                    name.namespace,
                    module.definitions().resolve(*id).unwrap().to_path(),
                )
            })
            .collect();
        for snapshot in [&snapshot, &editor] {
            assert_eq!(selected(snapshot, &module.records().identity), expected);
        }
    }

    // An enum member has no type slot, even if its unqualified name also
    // names a type in the enum's module. Check standalone text without a snapshot scope.
    let view = standalone(&variant_only, &cancel).unwrap();
    let variant_owner = &variant_only.records().identity;
    let mut inputs = owners();
    inputs.push(capture(variant_owner, &view.text));
    let docs = sources
        .replace_captured(
            inputs,
            environment(PackageScope {
                dependency_aliases: [("left".into(), left.package.clone())].into(),
                ..Default::default()
            }),
            &cancel,
        )
        .unwrap();
    let editor = AnalysisDatabase::default()
        .declarations(docs, &cancel)
        .unwrap();
    let expected = variant_only
        .definitions()
        .resolve(variant)
        .unwrap()
        .to_path();
    assert_eq!(
        selected(&editor, variant_owner),
        [(NameNamespace::Value, expected)].into()
    );

    // A unique public type in the correct package and namespace is not enough:
    // the registration names a struct, not this trait with the identical spelling.
    let mut replaced = owners();
    replaced
        .iter_mut()
        .find(|doc| doc.module == right)
        .unwrap()
        .text = "pub trait Token {}".into();
    db.set_native_modules(vec![split]);
    let source = sources
        .replace_captured(replaced, packages, &cancel)
        .unwrap();
    let error = db.declarations(source, &cancel).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("export Type Selected does not resolve"),
        "{error}"
    );
}
