use crate::{
    analysis::AnalysisDatabase,
    imports::{
        BindingOrigin, ModuleGraph, ModuleOrderError, NamespaceId, ResolvedTarget,
        catalog::{LookupContext, LookupResult},
        solver::ImportSolveError,
    },
    lower::lower_module,
    tests::with_foundation_sources,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, map::DefinitionContext},
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::declaration::names::NameNamespace;

fn document(package: &str, name: &str, text: &str) -> CapturedSource {
    let key = format!("mem://{package}/{name}.kgr");
    CapturedSource {
        display_name: key.clone(),
        key,
        module: ModuleIdentity {
            package: PackageId(package.into()),
            path: vec![name.into()],
        },
        text: text.into(),
    }
}

#[test]
fn selected_source_prelude_tracks_late_exports_and_stays_weak() {
    let prelude = || {
        document(
            "defaults",
            "implicit",
            "pub use crate::z_exports::*; pub(crate) fn restricted() {}",
        )
    };
    let documents = || {
        vec![
            document("app", "a", "fn Option() {}"),
            document("app", "local", "pub fn Some() {} pub fn make() {}"),
            document(
                "app",
                "shadow",
                "use crate::local::*; use crate::local::make as None;",
            ),
            prelude(),
            document(
                "defaults",
                "z_exports",
                "pub use core::option::{Option, Some, None};",
            ),
        ]
    };
    let mut database = SourceDatabase::default();
    let mut analysis = AnalysisDatabase::default();
    let cancel = CancellationToken::default();
    let packages = |selected: bool| {
        let target = prelude().module;
        PackageEnvironment::from_projection(
            [
                (
                    PackageId("app".into()),
                    PackageScope {
                        dependency_aliases: [("names".into(), target.package.clone())].into(),
                        prelude: selected.then_some(target.clone()),
                        ..PackageScope::default()
                    },
                ),
                (target.package, PackageScope::default()),
            ]
            .into(),
        )
        .unwrap()
    };
    let unselected = database
        .replace_captured(documents(), packages(false), &cancel)
        .unwrap();
    let selected = database
        .replace_captured(documents(), packages(true), &cancel)
        .unwrap();
    assert_ne!(unselected.revision(), selected.revision());
    // Check the retained, unselected capture after the selected one on the same analysis DB.
    for (enabled, snapshot) in [(true, selected), (false, unselected)] {
        let declared = analysis
            .declarations(with_foundation_sources(snapshot), &cancel)
            .unwrap();
        let graph = declared.module_graph();
        let catalog = &graph.catalog;
        let module = |package: &str, name: &str| {
            catalog
                .definitions()
                .lookup_module_path(&PackageId(package.into()), &[name.into()])
                .unwrap()
        };
        let app = module("app", "a");
        let prelude = module("defaults", "implicit");
        let exports = module("defaults", "z_exports");
        let core_option = module("kagari-core", "option");
        let facts = &graph.node(&app).unwrap().imports;
        assert_eq!(facts.dependencies.contains(&prelude), enabled);
        let reachable = graph.reachable_order(&app, &cancel).unwrap();
        for owner in [prelude, exports, core_option] {
            assert_eq!(reachable.contains(&owner), enabled);
        }
        let lookup = |importer, name: &str, namespace| {
            let scope = &graph.node(&importer).unwrap().imports.scope;
            catalog
                .lookup_name(scope, name, namespace, &cancel)
                .unwrap()
        };
        let type_ns = NameNamespace::Type;
        let value_ns = NameNamespace::Value;
        let canonical = |name: &str, namespace| {
            lookup(app, name, namespace)
                .hit()
                .expect("canonical name")
                .target
        };
        for (name, namespace) in [("Option", type_ns), ("Some", value_ns), ("None", value_ns)] {
            let result = lookup(app, name, namespace);
            let qualified = canonical(&format!("names::implicit::{name}"), namespace);
            if enabled {
                let hit = result.hit().expect("late prelude export");
                assert!(matches!(hit.via.as_slice(), [BindingOrigin::Prelude(_)]));
                assert!(
                    matches!(&hit.target, ResolvedTarget::Source(source) if source.unit.module == core_option)
                );
                assert_eq!(hit.target, qualified);
                assert_eq!(
                    hit.target,
                    canonical(&format!("core::option::{name}"), namespace)
                );
            } else {
                assert_eq!(result, LookupResult::Missing);
            }
        }
        assert!(
            matches!(canonical("Option", value_ns), ResolvedTarget::Source(source) if source.unit.module == app)
        );
        assert_eq!(lookup(app, "restricted", value_ns), LookupResult::Missing);
        let shadow = module("app", "shadow");
        let local = module("app", "local");
        for name in ["Some", "None"] {
            let hit = lookup(shadow, name, value_ns).hit().unwrap();
            assert!(
                matches!(hit.target, ResolvedTarget::Source(source) if source.unit.module == local)
            );
            assert!(matches!(
                (name, hit.via.as_slice()),
                ("Some", [BindingOrigin::GlobImport(_)])
                    | ("None", [BindingOrigin::NamedImport(_)])
            ));
        }
        assert_eq!(
            matches!(lookup(shadow, "Option", type_ns), LookupResult::Found(_)),
            enabled
        );
        if enabled {
            let app_ns = NamespaceId::Module(catalog.modules[&app][0]);
            assert!(matches!(
                catalog
                    .lookup_member(
                        &LookupContext::new(&prelude),
                        &app_ns,
                        "Some",
                        value_ns,
                        &cancel
                    )
                    .unwrap(),
                LookupResult::Inaccessible(_)
            ));
        }
        let owners = graph.reachable_order(&prelude, &cancel).unwrap();
        assert!(!owners.contains(&app));
        assert_eq!(lookup(exports, "names", type_ns), LookupResult::Missing);
        assert_eq!(lookup(app, "defaults", type_ns), LookupResult::Missing);
    }
}

#[test]
fn selected_prelude_does_not_activate_unreferenced_rootless_dependencies() {
    let extension = PackageId("extension".into());
    let prelude = document("defaults", "implicit", "");
    let scope = PackageScope {
        dependency_aliases: [("extension".into(), extension.clone())].into(),
        prelude: Some(prelude.module.clone()),
        ..PackageScope::default()
    };
    let packages = PackageEnvironment::new(
        [
            (PackageId("app".into()), scope.clone()),
            (PackageId("activate".into()), scope),
            (extension, PackageScope::default()),
            (prelude.module.package.clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let cancel = CancellationToken::default();
    let snapshot = SourceDatabase::default()
        .replace_captured(
            vec![
                document("app", "main", ""),
                document("activate", "main", "use extension as _;"),
                document("extension", "api", "pub struct Token {}"),
                prelude,
            ],
            packages,
            &cancel,
        )
        .unwrap();
    let declared = AnalysisDatabase::default()
        .declarations(snapshot, &cancel)
        .unwrap();
    let graph = declared.module_graph();
    let catalog = &graph.catalog;
    let module = |package: &str, path: &[String]| {
        catalog
            .definitions()
            .lookup_module_path(&PackageId(package.into()), path)
            .unwrap()
    };
    let app = module("app", &["main".into()]);
    let activate = module("activate", &["main".into()]);
    let prelude = module("defaults", &["implicit".into()]);
    let extension_root = module("extension", &[]);
    let extension_api = module("extension", &["api".into()]);
    assert!(graph.node(&extension_root).is_none());
    let unused = graph.reachable_order(&app, &cancel).unwrap();
    assert!(unused.contains(&prelude));
    assert!(!unused.contains(&extension_api));
    let used = graph.reachable_order(&activate, &cancel).unwrap();
    assert!(used.contains(&prelude));
    assert!(used.contains(&extension_api));
    let facts = &graph.node(&activate).unwrap().imports;
    assert_eq!(
        facts.directives[0].resolution.target(),
        Some(&ResolvedTarget::Namespace(NamespaceId::InstalledPrefix(
            extension_root
        )))
    );
    assert!(
        facts
            .scope
            .lookup("extension", NameNamespace::Type)
            .is_none()
    );
    let prelude_scope = &graph.node(&prelude).unwrap().imports.scope;
    assert_eq!(
        catalog
            .lookup_name(
                prelude_scope,
                "extension::api::Token",
                NameNamespace::Type,
                &cancel
            )
            .unwrap(),
        LookupResult::Missing
    );
}

#[test]
fn selected_prelude_requires_one_exact_source_unit() {
    let app = || document("app", "main", "");
    let prelude = || document("defaults", "implicit", "");
    let target = prelude().module;
    let packages = PackageEnvironment::from_projection(
        [
            (
                app().module.package,
                PackageScope {
                    prelude: Some(target.clone()),
                    ..PackageScope::default()
                },
            ),
            (target.package.clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let mut nested = document("defaults", "nested", "");
    nested.module.path.insert(0, "implicit".into());
    let mut duplicate = document("defaults", "duplicate", "");
    duplicate.module = target.clone();
    let cancel = CancellationToken::default();
    for (documents, problem) in [
        (
            vec![app(), document("other", "implicit", ""), nested],
            "missing",
        ),
        (vec![app(), prelude(), duplicate], "ambiguous"),
    ] {
        // Capture admission rejects duplicate identities before they can reach the solver.
        let lowered = documents
            .into_iter()
            .map(|doc| {
                lower_module(&SourceFile::new_in_module(doc.key, doc.text, doc.module).unwrap())
            })
            .collect::<Vec<_>>();
        assert!(matches!(
            ModuleGraph::build_with_limits(
                &lowered,
                &DefinitionContext::new().unwrap(),
                &packages,
                &cancel,
                None,
            ),
            Err(ImportSolveError::Packages(detail))
                if detail == format!("selected prelude {target} for app is {problem}")
        ));
    }
}

#[test]
fn selected_prelude_checks_module_access_and_imports_only_public_members() {
    let app = document("app", "main", "");
    let owner = document(
        "defaults",
        "root",
        "mod implicit { pub fn visible() {} pub(crate) fn restricted() {} }",
    );
    let app_identity = app.module.clone();
    let owner_identity = owner.module.clone();
    let mut target = owner_identity.clone();
    target.path.push("implicit".into());
    let scope = PackageScope {
        prelude: Some(target.clone()),
        ..PackageScope::default()
    };
    let packages = PackageEnvironment::from_projection(
        [
            (app_identity.package.clone(), scope.clone()),
            (owner_identity.package.clone(), scope),
        ]
        .into(),
    )
    .unwrap();
    let cancel = CancellationToken::default();
    let snapshot = SourceDatabase::default()
        .replace_captured(vec![app, owner], packages, &cancel)
        .unwrap();
    let declared = AnalysisDatabase::default()
        .declarations(snapshot, &cancel)
        .unwrap();
    let graph = declared.module_graph();
    let module = |identity| graph.catalog.definitions().lookup_module(identity).unwrap();
    let app_handle = module(&app_identity);
    let owner_handle = module(&owner_identity);
    let prelude = module(&target);
    let app_imports = &graph.node(&app_handle).unwrap().imports;
    assert!(!app_imports.dependencies.contains(&prelude));
    assert!(matches!(
        app_imports.diagnostics.as_slice(),
        [diagnostic] if diagnostic.kind == DiagnosticKind::ImportNotPublic { path: target.to_string() }
    ));
    assert!(matches!(
        graph.reachable_order(&app_handle, &cancel),
        Err(ModuleOrderError::InvalidImports(identity)) if identity == app_identity
    ));
    let lookup = |importer, name: &str| {
        let scope = &graph.node(&importer).unwrap().imports.scope;
        graph
            .catalog
            .lookup_name(scope, name, NameNamespace::Value, &cancel)
            .unwrap()
    };
    assert_eq!(lookup(app_handle, "visible"), LookupResult::Missing);
    assert!(matches!(
        lookup(owner_handle, "visible")
            .hit()
            .unwrap()
            .via
            .as_slice(),
        [BindingOrigin::Prelude(_)]
    ));
    assert!(matches!(
        lookup(owner_handle, "self::implicit::restricted"),
        LookupResult::Found(_)
    ));
    assert_eq!(lookup(owner_handle, "restricted"), LookupResult::Missing);
}
