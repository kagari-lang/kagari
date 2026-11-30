use crate::{
    analysis::{AnalysisDatabase, error::AnalysisError},
    imports::{
        BindingOrigin, NamespaceId, ResolvedTarget,
        catalog::{LookupContext, LookupResult},
        environment::{ImportEnvironment, ModuleScope},
        solver::ImportSolveError,
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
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
    let documents = || {
        vec![
            document("app", "a", "fn Option() {}"),
            document("app", "local", "pub fn Some() {} pub fn make() {}"),
            document(
                "app",
                "shadow",
                "use crate::local::*; use crate::local::make as None;",
            ),
            document(
                "std",
                "prelude",
                "pub use crate::z_exports::*; pub(crate) fn restricted() {}",
            ),
            document(
                "std",
                "z_exports",
                "pub use core::option::{Option, Some, None};",
            ),
        ]
    };
    let mut database = SourceDatabase::default();
    let mut analysis = AnalysisDatabase::default();
    let cancel = CancellationToken::default();
    let packages = PackageEnvironment::default();
    let unselected = database
        .replace_captured(documents(), packages.clone(), &cancel)
        .unwrap();
    let selected = database
        .replace_captured(documents(), packages.with_standard_library(), &cancel)
        .unwrap();
    assert_ne!(unselected.revision(), selected.revision());
    // Check the retained, unselected capture after the selected one on the same analysis DB.
    for (enabled, snapshot) in [(true, selected), (false, unselected)] {
        let declared = analysis.declarations(snapshot, &cancel).unwrap();
        let graph = declared.module_graph();
        let catalog = &graph.catalog;
        let module = |package: &str, name: &str| {
            catalog
                .definitions()
                .lookup_module_path(&PackageId(package.into()), &[name.into()])
                .unwrap()
        };
        let app = module("app", "a");
        let prelude = module("std", "prelude");
        let core_option = module("kagari-core", "option");
        let facts = &graph.node(&app).unwrap().imports;
        assert_eq!(facts.dependencies.contains(&prelude), enabled);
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
            let qualified = lookup(app, &format!("std::prelude::{name}"), namespace);
            if enabled {
                let hit = result.hit().expect("late prelude export");
                assert!(matches!(hit.via.as_slice(), [BindingOrigin::Prelude(_)]));
                assert!(
                    matches!(&hit.target, ResolvedTarget::Source(source) if source.unit.module == core_option)
                );
                assert_eq!(hit.target, qualified.hit().unwrap().target);
                assert_eq!(
                    hit.target,
                    canonical(&format!("core::option::{name}"), namespace)
                );
            } else {
                assert_eq!(result, LookupResult::Missing);
                assert_eq!(qualified, LookupResult::Missing);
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
        for (module, node) in graph.modules() {
            let owner = catalog.identity(*module).package.0.as_str();
            if matches!(owner, "kagari-core" | "kagari-alloc") {
                assert!(!node.dependencies().contains(&prelude));
                assert_eq!(lookup(*module, "std", type_ns), LookupResult::Missing);
            }
            if matches!(owner, "kagari-core" | "kagari-alloc" | "std") {
                assert!(
                    node.imports
                        .scope
                        .entries
                        .values()
                        .flat_map(|slots| slots.iter())
                        .all(|(_, entry)| {
                            entry
                                .implicit
                                .iter()
                                .all(|binding| !matches!(binding.origin, BindingOrigin::Prelude(_)))
                        })
                );
            }
        }
    }
}

#[test]
fn selected_prelude_does_not_activate_unreferenced_rootless_dependencies() {
    let extension = PackageId("extension".into());
    let scope = PackageScope {
        dependency_aliases: [("extension".into(), extension.clone())].into(),
        ..PackageScope::default()
    };
    let packages = PackageEnvironment::new(
        [
            (PackageId("app".into()), scope.clone()),
            (PackageId("activate".into()), scope),
            (extension, PackageScope::default()),
        ]
        .into(),
    )
    .unwrap()
    .with_standard_library();
    let cancel = CancellationToken::default();
    let snapshot = SourceDatabase::default()
        .replace_captured(
            vec![
                document("app", "main", ""),
                document("activate", "main", "use extension as _;"),
                document("extension", "api", "pub struct Token {}"),
                document("std", "prelude", ""),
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
    let prelude = module("std", &["prelude".into()]);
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
fn source_selection_rejects_missing_owner_and_conflicting_alias_or_legacy_scope() {
    let app = || document("app", "main", "");
    let other = || document("other", "prelude", "");
    let standard = || document("std", "prelude", "");
    let default = PackageEnvironment::default().with_standard_library();
    let conflict = PackageEnvironment::new(
        [
            (
                app().module.package,
                PackageScope {
                    dependency_aliases: [("std".into(), other().module.package)].into(),
                    ..PackageScope::default()
                },
            ),
            (other().module.package, PackageScope::default()),
        ]
        .into(),
    )
    .unwrap()
    .with_standard_library();
    let cancel = CancellationToken::default();
    let mut analysis = AnalysisDatabase::default();
    let mut database = SourceDatabase::default();
    let mut reject = |documents, packages, message| {
        let source = database
            .replace_captured(documents, packages, &cancel)
            .unwrap();
        assert!(matches!(
            analysis.declarations(source, &cancel),
            Err(AnalysisError::Imports(ImportSolveError::Packages(detail))) if detail == message
        ));
    };
    reject(
        vec![app(), other()],
        default.clone(),
        "selected standard library requires one authored std::prelude module",
    );
    reject(
        vec![app(), other(), standard()],
        conflict,
        "conflicting package binding std of app: selected other, bundled std",
    );
    analysis.set_import_environment(ImportEnvironment {
        modules: [(app().module, ModuleScope::default())].into(),
    });
    let source = database
        .replace_captured(vec![app(), standard()], default, &cancel)
        .unwrap();
    assert!(matches!(
        analysis.declarations(source, &cancel),
        Err(AnalysisError::Imports(ImportSolveError::Packages(detail))) if detail.contains("cannot be combined with legacy import scopes")
    ));
}
