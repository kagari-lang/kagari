use crate::{
    db::{ProjectView, SemanticDb},
    tests::{
        authored_sources, import_test_identity as identity, insert_import_test_source as insert,
        with_foundation_sources,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::packaged_modules;
use kagari_hir::imports::{ModuleGraph, NamespaceId, ResolvedTarget, SourceDeclRef, SourceItem};
use kagari_hir::{
    imports::catalog::{LookupContext, LookupResult},
    lower::lower_module,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_types::names::NameNamespace;
use std::{collections::BTreeMap, slice};

pub(super) fn analyze(db: &SourceDatabase) -> ProjectView {
    SemanticDb::default()
        .snapshot(db.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn wildcard_imports_detect_conflicts_and_reject_nonmodule_targets() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "left",
        "pub struct Marker {} pub fn same() -> i32 { 1 }",
    );
    insert(
        &mut db,
        "right",
        "pub fn Marker() -> i32 { 42 } pub fn same() -> i32 { 2 }",
    );
    let independent = insert(
        &mut db,
        "independent",
        "use pkg::left::Marker; use pkg::right::*; fn main() -> i32 { val value: Marker = Marker {}; Marker() }",
    );
    let snapshot = analyze(&db);
    snapshot
        .check_program(independent, &Default::default())
        .unwrap();
    let imports =
        "use pkg::left::*; use pkg::right::*; use pkg::left::*; fn main() -> i32 { same() }";
    let conflict = insert(&mut db, "conflict", imports);
    let invalid = insert(
        &mut db,
        "invalid",
        "use pkg::left::same::*; fn main() -> i32 { 42 }",
    );
    let snapshot = analyze(&db);
    let duplicate = snapshot
        .module(conflict)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics()
        .iter()
        .find(|d| matches!(&d.kind, DiagnosticKind::DuplicateImport { name } if name == "same"))
        .unwrap();
    let first = duplicate.related().unwrap();
    let conflicting = duplicate.span.unwrap();
    assert_eq!(first.start, imports.find("pkg::left").unwrap());
    assert_eq!(&imports[first.start..first.end], "pkg::left::*");
    assert_eq!(
        &imports[conflicting.start..conflicting.end],
        "pkg::right::*"
    );
    assert!(
        snapshot
            .module(invalid)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::InvalidGlobTarget { .. }))
    );
}

#[test]
fn private_inline_children_are_not_importable_from_other_modules() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "root",
        "mod child { pub fn value() -> i32 { 42 } }",
    );
    let outsider = insert(
        &mut db,
        "outsider",
        "use pkg::root::child; fn main() -> i32 { child::value() }",
    );
    let snapshot = analyze(&db);
    assert!(
        snapshot
            .module(outsider)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ImportNotPublic { .. }))
    );
}

#[test]
fn scoped_visibility_allows_parent_tree_and_rejects_outsiders() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "root",
        "pub mod family { pub(super) fn shared() -> i32 { 7 } fn hidden() -> i32 { 8 } pub(super) mod child { pub fn value() -> i32 { 9 } } }",
    );
    let parent = insert(
        &mut db,
        "root::caller",
        "use pkg::root::family::shared; use pkg::root::family::child::value; fn main() -> i32 { shared() + value() }",
    );
    let sibling = insert(
        &mut db,
        "root::family::sibling",
        "use pkg::root::family::hidden; fn main() -> i32 { hidden() }",
    );
    let snapshot = analyze(&db);
    assert!(
        snapshot
            .module(parent)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        snapshot
            .module(parent)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    assert!(
        snapshot
            .module(sibling)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        snapshot
            .module(sibling)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    snapshot.check_program(parent, &Default::default()).unwrap();
    snapshot
        .check_program(sibling, &Default::default())
        .unwrap();
    let outsider = insert(
        &mut db,
        "outsider",
        "use pkg::root::family::shared; use pkg::root::family::child;",
    );
    let snapshot = analyze(&db);
    assert!(
        snapshot
            .module(outsider)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .filter(|d| matches!(d.kind, DiagnosticKind::ImportNotPublic { .. }))
            .count()
            >= 2
    );
}

#[test]
fn reexports_cannot_widen_private_items_or_modules() {
    let mut db = SourceDatabase::default();
    let facade = insert(
        &mut db,
        "facade",
        "mod hidden { pub fn value() -> i32 { 1 } pub struct secret {} fn secret() -> i32 { 2 } } pub use self::hidden::value; pub use self::hidden::secret; pub use self::hidden as leaked;",
    );
    let outsider = insert(
        &mut db,
        "outsider",
        "use pkg::facade::value; fn main() -> i32 { value() }",
    );
    let snapshot = analyze(&db);
    let errors = snapshot
        .module(facade)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics()
        .iter()
        .filter(|d| matches!(d.kind, DiagnosticKind::ImportNotPublic { .. }))
        .count();
    assert_eq!(
        errors,
        2,
        "{:?}",
        snapshot
            .module(facade)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    assert!(
        snapshot
            .module(outsider)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        snapshot
            .module(outsider)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
}

#[test]
fn package_visibility_covers_siblings_but_not_other_packages_or_public_reexports() {
    let mut db = SourceDatabase::default();
    insert(
        &mut db,
        "root",
        "pub mod inner { pub(crate) fn value() -> i32 { 7 } pub(crate) struct Data { pub(crate) val value: i32 } } pub(crate) use self::inner::value as shared;",
    );
    let sibling = insert(
        &mut db,
        "sibling",
        "use pkg::root::shared; use pkg::root::inner::Data; fn main() -> i32 { val data = Data { value: shared() }; data.value }",
    );
    let snapshot = analyze(&db);
    assert!(
        snapshot
            .module(sibling)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        snapshot
            .module(sibling)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    snapshot
        .check_program(sibling, &Default::default())
        .unwrap();
    let leak = insert(&mut db, "leak", "pub use pkg::root::shared as leaked;");
    let foreign_path = "mem://foreign";
    db.bind_module(foreign_path, ModuleIdentity::root("other"))
        .unwrap();
    let foreign = db
        .set(
            foreign_path,
            "use pkg::root::shared; use pkg::root::inner::Data;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    db.bind_module("mem://package", ModuleIdentity::root("pkg"))
        .unwrap();
    db.set("mem://package", "pub mod root;".into(), SourceLayer::Base)
        .unwrap();
    let packages = PackageEnvironment::new(
        [
            (PackageId::new("pkg"), PackageScope::default()),
            (
                PackageId::new("other"),
                PackageScope {
                    dependency_aliases: [("pkg".into(), PackageId::new("pkg"))].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let captured = db
        .snapshot()
        .files()
        .map(|file| CapturedSource {
            key: file.name().into(),
            display_name: file.name().into(),
            module: file.module_identity().clone(),
            text: file.text().into(),
        })
        .collect();
    let source = db
        .replace_captured(captured, packages, &Default::default())
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(source, &Default::default())
        .unwrap();
    for (file, expected) in [(foreign, 2), (leak, 1)] {
        let result = snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        assert_eq!(
            result
                .diagnostics()
                .iter()
                .filter(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::ImportNotPublic { .. }
                ))
                .count(),
            expected,
            "{:?}",
            result.diagnostics()
        );
    }
}

#[test]
fn wildcard_import_expands_authored_native_module_declarations() {
    let mut docs = SourceDatabase::default();
    let inputs = authored_sources(
        &mut docs,
        [
            (
                "pkg",
                "root",
                include_str!("../../tests/fixtures/imports/native_wildcard_client.kgr"),
            ),
            (
                "demo",
                "",
                include_str!("../../tests/fixtures/imports/native_wildcard_provider.kgr"),
            ),
        ],
        &[("pkg", "demo", "demo")],
    );
    let root = inputs
        .files()
        .find(|file| file.module_identity() == &identity("root"))
        .unwrap()
        .id();
    let snapshot = SemanticDb::default()
        .snapshot(inputs, &Default::default())
        .unwrap();
    let imports = &snapshot
        .module_graph()
        .node(&identity("root"))
        .unwrap()
        .imports;
    assert!(matches!(
        imports
            .scope
            .lookup("echo", NameNamespace::Value)
            .and_then(|b| b.target()),
        Some(ResolvedTarget::Source(SourceDeclRef {
            item: SourceItem::Function(_),
            ..
        }))
    ));
    assert!(
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
}

#[test]
fn diamond_has_deterministic_reachable_order() {
    let mut db = SourceDatabase::default();
    let root = insert(
        &mut db,
        "root",
        "use pkg::right; use pkg::left; fn good() -> i32 { 42 }",
    );
    insert(&mut db, "right", "use pkg::shared;");
    insert(&mut db, "left", "use pkg::shared;");
    insert(&mut db, "shared", "pub fn value() -> i32 { 7 }");
    let unrelated = db
        .set(
            "mem://unrelated",
            "use self as recursive;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(with_foundation_sources(db.snapshot()), &Default::default())
        .unwrap();
    let graph = snapshot.module_graph();
    let reachable = |id: &ModuleIdentity| graph.reachable_order(id, &Default::default()).unwrap();
    assert_eq!(
        reachable(&identity("root")),
        ["left", "right", "root", "shared"].map(identity)
    );
    // Foundation sources are indexed, but this file's self import reaches none of them.
    let foundation = packaged_modules()[0].module_identity();
    assert!(graph.node(foundation).is_some());
    let unrelated = snapshot
        .module(unrelated)
        .unwrap()
        .source()
        .module_identity();
    assert_eq!(reachable(unrelated), slice::from_ref(unrelated));
    assert!(
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(snapshot.check_program(root, &Default::default()).is_ok());
}

#[test]
fn inline_and_physical_child_module_collision_is_ambiguous() {
    let mut db = SourceDatabase::default();
    insert(&mut db, "api", "pub fn child() -> i32 { 1 }");
    // Only the physical child owns an implementation. The empty inline
    // child must never be queried for its source range during recovery.
    let physical = insert(
        &mut db,
        "api::child",
        include_str!("../../tests/fixtures/analysis/ambiguous_child.kgr"),
    );
    let root = insert(&mut db, "root", "use pkg::api; use pkg::api::child;");
    let mut analysis = SemanticDb::default();
    // Distinct type/value namespace spellings are valid in the original snapshot.
    let snapshot = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    assert!(
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    db.set("mem://api", "pub mod child {}".into(), SourceLayer::Overlay)
        .unwrap();
    let ambiguous = analysis
        .snapshot(db.snapshot(), &Default::default())
        .unwrap();
    let child = ambiguous
        .module(physical)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(
        child
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::DuplicateDeclaration { .. })),
        "{:?}",
        child.diagnostics()
    );
    assert!(
        ambiguous.module(root).unwrap().signature_diagnostics(&Default::default()).unwrap().iter().any(|d| {
            matches!(&d.kind, DiagnosticKind::AmbiguousImport { path } if path == "pkg::api::child")
        }),
        "{:?}",
        ambiguous.module(root).unwrap().signature_diagnostics(&Default::default()).unwrap()
    );
    // The overlay cannot change the retained successful import graph.
    assert!(
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn package_projection_resolves_rootless_imports_and_only_links_used_packages() {
    let app = PackageId::new("app");
    let inventory = PackageId::new("inventory");
    let extension = PackageId::new("extension");
    let spare = PackageId::new("spare");
    let absent = PackageId::new("absent");
    let packages = PackageEnvironment::from_projection(BTreeMap::from([
        (
            app.clone(),
            PackageScope {
                dependency_aliases: [
                    ("items".into(), inventory.clone()),
                    ("extension".into(), extension.clone()),
                    ("spare".into(), spare.clone()),
                    ("absent".into(), absent.clone()),
                ]
                .into(),
                ..Default::default()
            },
        ),
        (
            inventory.clone(),
            PackageScope {
                dependency_aliases: [("app".into(), app.clone())].into(),
                ..Default::default()
            },
        ),
        (extension.clone(), PackageScope::default()),
        (spare.clone(), PackageScope::default()),
        (absent, PackageScope::default()),
    ]))
    .unwrap();
    // Put the consumer before the facade in logical order so its re-export must settle.
    let modules = [
        (&app, "a", "use crate::facade::Item;"),
        (&app, "facade", "pub use items::api::Token as Item;"),
        (&app, "qualified", "type Qualified = items::api::Token;"),
        (
            &app,
            "construct",
            "fn make() { val t = items::api::Token; }",
        ),
        (&app, "activate", "use extension as _;"),
        (&inventory, "api", "pub struct Token;"),
        (&extension, "api", ""),
        (&spare, "api", ""),
    ]
    .map(|(package, name, text)| CapturedSource {
        key: format!("mem://{package}/{name}"),
        display_name: name.into(),
        module: ModuleIdentity::new(package.clone(), [name]).unwrap(),
        text: text.into(),
    });
    let cancel = CancellationToken::default();
    let source = SourceDatabase::default()
        .replace_captured(modules.into(), packages, &cancel)
        .unwrap();
    let lowered = source
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();
    let graph = ModuleGraph::build_with_limits(
        lowered.iter().map(|module| (module, None)),
        source.packages(),
        &cancel,
        None,
        None,
        None,
    )
    .unwrap();
    let catalog = &graph.catalog;
    let module =
        |package: &PackageId, name: &str| ModuleIdentity::new(package.clone(), [name]).unwrap();
    let inventory_root = ModuleIdentity::root(inventory.clone());
    assert!(graph.node(&inventory_root).is_none());
    assert!(
        graph
            .modules()
            .all(|(_, node)| node.imports.diagnostics.is_empty())
    );
    let api = module(&inventory, "api");
    let consumer = module(&app, "a");
    let consumer_facts = &graph.node(&consumer).unwrap().imports;
    let resolution = &consumer_facts.directives[0].resolution;
    let targets = resolution.targets().copied().collect::<Vec<_>>();
    let [
        ResolvedTarget::Source(token),
        ResolvedTarget::UnitConstructor(constructor),
    ] = targets.as_slice()
    else {
        panic!("expected both roles of re-exported Token: {targets:?}");
    };
    assert_eq!(token, constructor);
    assert!(matches!(token.item, SourceItem::Struct(_)));
    assert_eq!(catalog.module_for_unit(&token.unit), Some(&api));
    assert_eq!(
        consumer_facts.foreign_sources().collect::<Vec<_>>(),
        [*token]
    );
    for target in &targets {
        let hit = catalog
            .resolve_name(&consumer_facts.scope, "Item", target.namespace(), &cancel)
            .unwrap();
        assert_eq!(hit.target, *target);
    }
    let construct = graph.node(&module(&app, "construct")).unwrap();
    assert!(construct.dependencies().contains(&api));
    assert_eq!(
        construct.imports.foreign_sources().collect::<Vec<_>>(),
        [*token]
    );

    let qualified = graph.node(&module(&app, "qualified")).unwrap();
    let resolved = catalog
        .resolve_name(
            &qualified.imports.scope,
            "items::api::Token",
            NameNamespace::Type,
            &cancel,
        )
        .unwrap();
    assert_eq!(resolved.target, ResolvedTarget::Source(*token));
    assert!(qualified.dependencies().contains(&api));
    assert!(
        qualified
            .imports
            .foreign_sources()
            .any(|source| &source == token)
    );
    assert_eq!(
        catalog
            .lookup_name(
                &qualified.imports.scope,
                "absent::api::Token",
                NameNamespace::Type,
                &cancel,
            )
            .unwrap(),
        LookupResult::Missing
    );
    let facade = module(&app, "facade");
    assert!(matches!(
        catalog
            .lookup_member(
                &LookupContext::new(&catalog.source_unit(&api).unwrap()),
                &NamespaceId::Module(catalog.source_unit(&facade).unwrap()),
                "items",
                NameNamespace::Type,
                &cancel,
            )
            .unwrap(),
        LookupResult::Inaccessible(_)
    ));

    let activation = graph.node(&module(&app, "activate")).unwrap();
    assert!(
        activation
            .dependencies()
            .contains(&module(&extension, "api"))
    );
    assert!(
        activation
            .imports
            .scope
            .lookup("extension", NameNamespace::Type)
            .is_none()
    );
    let reachable = graph.reachable_order(&consumer, &cancel).unwrap();
    assert!(!reachable.contains(&module(&spare, "api")));
}

#[test]
fn explicit_package_alias_selects_calls_in_imports_and_qualified_paths() {
    let mut sources = SourceDatabase::default();
    let inputs = authored_sources(
        &mut sources,
        [
            (
                "left",
                "",
                include_str!("../../tests/fixtures/imports/alias_left.kgr"),
            ),
            (
                "right",
                "",
                include_str!("../../tests/fixtures/imports/alias_right.kgr"),
            ),
            (
                "app",
                "",
                include_str!("../../tests/fixtures/imports/alias_client.kgr"),
            ),
        ],
        &[("app", "left", "right")],
    );
    let root = inputs
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let snapshot = SemanticDb::default()
        .snapshot(inputs, &Default::default())
        .unwrap();
    snapshot.check_program(root, &Default::default()).unwrap();
    let file = snapshot.module(root).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let calls = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter_map(|(id, _)| facts.typed.type_table().call_resolution(id))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    for call in calls {
        let crate::typeck::table::CallTarget::SourceFunction(target) = call.target else {
            panic!("source function call")
        };
        assert_eq!(target.module().package().as_str(), "right");
    }
}

#[test]
fn cycles_are_reachable_without_invalidating_dependents() {
    let mut db = SourceDatabase::default();
    let a = insert(&mut db, "a", "use pkg::b; fn good() -> i32 { 42 }");
    insert(&mut db, "b", "use pkg::a;");
    let caller = insert(&mut db, "caller", "use pkg::a;");
    let snapshot = analyze(&db);
    let graph = snapshot.module_graph();
    assert_eq!(
        graph
            .reachable_order(&identity("caller"), &Default::default())
            .unwrap(),
        ["a", "b", "caller"].map(identity)
    );
    assert!(
        snapshot
            .module(caller)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let diagnostics = snapshot
        .module(a)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(diagnostics.is_empty());

    let mut seeded = SourceDatabase::default();
    insert(
        &mut seeded,
        "a",
        "pub fn value() -> i32 { 42 } pub use pkg::b::*;",
    );
    insert(&mut seeded, "b", "pub use pkg::a::*;");
    let caller = insert(
        &mut seeded,
        "caller",
        "use pkg::b::value; fn main() -> i32 { value() }",
    );
    insert(&mut seeded, "dual_a", "pub use pkg::dual_b::Root as N;");
    insert(
        &mut seeded,
        "dual_b",
        "pub use pkg::a as Root; pub use pkg::dual_a::N::value as Root;",
    );
    let dual_caller = insert(
        &mut seeded,
        "dual_caller",
        "use pkg::dual_a::N; fn main() -> i32 { N() + N::value() }",
    );
    let solved = analyze(&seeded);
    solved.check_program(caller, &Default::default()).unwrap();
    assert!(
        solved
            .check_program(dual_caller, &Default::default())
            .is_ok(),
        "{:?}",
        solved
            .module(dual_caller)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    let input = seeded.snapshot();
    let lowered = input
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();

    let forward = ModuleGraph::build(&lowered, &Default::default()).unwrap();
    let reverse = ModuleGraph::build(lowered.iter().rev(), &Default::default()).unwrap();
    // Catalog-local addresses differ; compare the settled graph and canonical targets.
    let project = |graph: &ModuleGraph| {
        graph
            .modules()
            .map(|(identity, node)| {
                let targets = node
                    .imports
                    .directives
                    .iter()
                    .flat_map(|directive| {
                        directive
                            .resolution
                            .targets()
                            .map(|target| match target {
                                ResolvedTarget::Namespace(namespace) => (
                                    target.namespace(),
                                    graph
                                        .catalog
                                        .module_for_namespace(namespace)
                                        .unwrap()
                                        .clone(),
                                    None,
                                ),
                                ResolvedTarget::Source(source)
                                | ResolvedTarget::UnitConstructor(source) => (
                                    target.namespace(),
                                    graph.catalog.module_for_unit(&source.unit).unwrap().clone(),
                                    Some(source.item),
                                ),
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                (
                    identity.clone(),
                    node.dependencies().to_vec(),
                    node.imports.diagnostics.clone(),
                    targets,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(project(&forward), project(&reverse));
}

#[test]
fn package_prefixes_fill_only_vacant_type_slots() {
    let mut db = SourceDatabase::default();
    insert(&mut db, "api", "pub fn child() -> i32 { 42 }");
    insert(
        &mut db,
        "api::child",
        "pub struct Token { pub val id: i32 }",
    );
    let caller = insert(
        &mut db,
        "caller",
        "use pkg::api::child;\nuse pkg::api::child::Token;\nfn main() -> i32 { val t: Token = Token { id: child() }; t.id }\n",
    );
    insert(&mut db, "typed", "pub struct Child {}");
    insert(&mut db, "typed::Child", "pub struct Token {}");
    let snapshot = analyze(&db);
    snapshot.check_program(caller, &Default::default()).unwrap();

    let graph = snapshot.module_graph();
    let api_unit = graph.catalog.source_unit(&identity("api")).unwrap();
    let (_, api_names) = graph
        .catalog
        .namespace_scope(&NamespaceId::Module(api_unit))
        .unwrap();
    assert!(
        api_names
            .candidates("child", NameNamespace::Value)
            .is_some()
    );
    assert!(api_names.candidates("child", NameNamespace::Type).is_some());

    let typed_unit = graph.catalog.source_unit(&identity("typed")).unwrap();
    let (_, typed_names) = graph
        .catalog
        .namespace_scope(&NamespaceId::Module(typed_unit))
        .unwrap();
    let slot = typed_names.entry("Child", NameNamespace::Type).unwrap();
    let [binding] = slot.strong.as_slice() else {
        panic!("expected the declared Child type");
    };
    assert!(matches!(
        binding.resolution.target(),
        Some(ResolvedTarget::Source(source))
            if source.unit == typed_unit && matches!(source.item, SourceItem::Struct(_))
    ));
    // A strong lookup would hide an incorrectly seeded implicit prefix.
    assert!(slot.implicit.is_empty());
}

mod aggregate;
mod alias;
mod authored;
mod cache;
mod participation;
mod prelude;
mod provenance;
mod signature;
mod solver;
mod types;
