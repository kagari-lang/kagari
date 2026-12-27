use crate::{
    imports::{
        BindingOrigin, DirectiveResolution, ModuleGraph, ModuleOrderError, ResolvedTarget,
        SourceItem, bindings::LookupOutcome, collect::collect_declarations, scope::NameResolution,
    },
    lower::lower_module,
    tests::{import_test_identity as identity, insert_import_test_source as insert},
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::names::NameNamespace;

mod provenance;
mod solver;

#[test]
fn renamed_unit_constructor_keeps_its_glob_owner_when_a_record_wins_type() {
    let mut db = SourceDatabase::default();
    let origin = insert(
        &mut db,
        "facade::origin",
        "pub value struct Token<T>; pub type Alias = Token<i32>; pub struct Both;",
    );
    let facade = insert(
        &mut db,
        "facade",
        "mod origin; pub struct Token {} pub use self::origin::*; pub use self::origin::*;",
    );
    insert(
        &mut db,
        "client",
        "use pkg::facade::{Token as T, Alias as A, Both};",
    );
    let modules = db
        .snapshot()
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();
    let cancel = CancellationToken::default();
    let graph = ModuleGraph::build(&modules, &cancel).unwrap();
    let facts = |name| {
        let imports = &graph.node(&identity(name)).unwrap().imports;
        assert!(imports.diagnostics.is_empty(), "{:?}", imports.diagnostics);
        imports
    };
    let relay = facts("facade");
    let client = facts("client");
    let lookup = |name, ns| {
        client
            .scope
            .lookup(name, ns)
            .and_then(NameResolution::target)
    };
    let Some(ResolvedTarget::Source(record)) = lookup("T", NameNamespace::Type) else {
        panic!("missing facade record");
    };
    let Some(ResolvedTarget::UnitConstructor(token)) = lookup("T", NameNamespace::Value) else {
        panic!("missing original constructor");
    };
    assert_eq!(record.unit.file, facade);
    assert_eq!(token.unit.file, origin);
    assert!(relay.foreign_sources().any(|source| source == token));
    let hit = graph
        .catalog
        .resolve_name(&relay.scope, "Token", NameNamespace::Value, &cancel)
        .unwrap();
    assert_eq!(hit.target, ResolvedTarget::UnitConstructor(token));
    assert!(
        hit.via.into_iter().eq(relay
            .directives
            .iter()
            .map(|d| BindingOrigin::GlobImport(d.id)))
    );
    let import = &client.directives[0];
    assert!(
        import
            .direct_dependencies
            .contains(&identity("facade::origin"))
    );
    assert!(import.direct_dependencies.contains(&identity("facade")));
    assert!(
        matches!(lookup("A", NameNamespace::Type), Some(ResolvedTarget::Source(source)) if matches!(source.item, SourceItem::TypeAlias(_)))
    );
    assert_eq!(lookup("A", NameNamespace::Value), None);

    let catalog = &graph.catalog;
    let importer = client.scope.source_unit().unwrap();
    let hidden = catalog.source_definition(&token).unwrap();
    assert!(client.foreign_sources().any(|source| source == token));
    assert!(
        !catalog
            .any_exposed_type_definition(&client.scope, |id| id == hidden, &cancel)
            .unwrap()
    );
    assert!(
        !catalog
            .directly_reaches_type(importer, hidden, &cancel)
            .unwrap()
    );
    let Some(ResolvedTarget::UnitConstructor(both)) = lookup("Both", NameNamespace::Value) else {
        panic!("missing dual-role export");
    };
    assert!(
        catalog
            .directly_reaches_type(importer, catalog.source_definition(&both).unwrap(), &cancel)
            .unwrap()
    );
}

#[test]
fn applied_value_records_only_its_arguments_as_type_paths() {
    let mut db = SourceDatabase::default();
    let origin = insert(&mut db, "origin", "pub struct Tag<T>;");
    let api = insert(
        &mut db,
        "api",
        "pub use pkg::origin::*; pub struct Tag<T> {} pub struct Arg {} pub enum Choice<T> { None, Some(T) }",
    );
    insert(
        &mut db,
        "client",
        "use pkg::api; fn make() { val t = api::Tag::<api::Arg>; val c = api::Choice<i32>::None; }",
    );
    let modules = db
        .snapshot()
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();
    let graph = ModuleGraph::build(&modules, &Default::default()).unwrap();
    let client = &graph.node(&identity("client")).unwrap().imports;
    assert!(client.diagnostics.is_empty(), "{:?}", client.diagnostics);
    let sources = client
        .foreign_sources()
        .map(|source| {
            let id = graph.catalog.source_definition(&source).unwrap();
            (source.unit.file, id.name().unwrap())
        })
        .collect::<Vec<_>>();
    assert!(sources.contains(&(origin, "Tag")), "{sources:?}");
    assert!(sources.contains(&(api, "Arg")), "{sources:?}");
    assert!(!sources.contains(&(api, "Tag")), "{sources:?}");
    assert!(sources.contains(&(api, "Choice")), "{sources:?}");
    assert!(sources.contains(&(api, "None")), "{sources:?}");
}

#[test]
fn unit_value_conflicts_and_recovery_do_not_change_type_selection() {
    let mut db = SourceDatabase::default();
    let local = insert(
        &mut db,
        "local",
        "struct Token; fn Token() {} struct Missing",
    );
    insert(&mut db, "left", "pub struct Token;");
    insert(&mut db, "right", "pub struct Token;");
    insert(&mut db, "strong", "use pkg::left::Token; fn Token() {}");
    insert(
        &mut db,
        "globs",
        "pub struct Token {} pub use pkg::left::*; pub use pkg::right::*;",
    );
    insert(&mut db, "hidden", "struct Token;");
    insert(
        &mut db,
        "client",
        "use pkg::globs::Token; use pkg::hidden::Token as Private;",
    );
    let modules = db
        .snapshot()
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();
    let cancel = CancellationToken::default();
    let graph = ModuleGraph::build(&modules, &cancel).unwrap();
    let facts = |name| &graph.node(&identity(name)).unwrap().imports;
    let (_, diagnostics) = collect_declarations(
        modules.iter().find(|m| m.source.id() == local).unwrap(),
        facts("local").clone(),
        graph.catalog.clone(),
        &cancel,
    );
    assert!(diagnostics.iter().any(
        |d| matches!(&d.kind, DiagnosticKind::DuplicateDeclaration { name } if name == "Token")
    ));
    let local = &facts("local").scope;
    assert!(matches!(
        local.lookup("Missing", NameNamespace::Type),
        Some(NameResolution::Unique(_))
    ));
    assert_eq!(local.lookup("Missing", NameNamespace::Value), None);
    for name in ["strong", "globs"] {
        assert!(facts(name).diagnostics.iter().any(
            |d| matches!(&d.kind, DiagnosticKind::DuplicateImport { name } if name == "Token")
        ));
    }
    for name in ["local", "strong", "globs", "client"] {
        let scope = &facts(name).scope;
        assert!(
            matches!(
                scope.lookup("Token", NameNamespace::Type),
                Some(NameResolution::Unique(ResolvedTarget::Source(_)))
            ),
            "{name}"
        );
        assert_eq!(
            scope.lookup("Token", NameNamespace::Value),
            Some(NameResolution::Ambiguous),
            "{name}"
        );
    }
    let client = facts("client");
    assert!(client.diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::AmbiguousImport { path } if path == "pkg::globs::Token")));
    let DirectiveResolution::Named(private) = client.directives[1].resolution else {
        panic!("expected named import")
    };
    assert_eq!(private.types, LookupOutcome::Inaccessible);
    assert_eq!(private.values, LookupOutcome::Inaccessible);
}

#[test]
fn graph_traversal_is_cancellable_and_uses_an_explicit_stack() {
    let mut db = SourceDatabase::default();
    for i in 0..1024 {
        insert(
            &mut db,
            &format!("m{i}"),
            &if i == 1023 {
                String::new()
            } else {
                format!("use pkg::m{};", i + 1)
            },
        );
    }
    let source = db.snapshot();
    let lowered = source
        .files()
        .map(|file| lower_module(file))
        .collect::<Vec<_>>();
    let graph = ModuleGraph::build(&lowered, &Default::default()).unwrap();
    assert_eq!(
        graph
            .reachable_order(&identity("m0"), &Default::default())
            .unwrap()
            .len(),
        1024
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        graph.reachable_order(&identity("m0"), &cancel),
        Err(ModuleOrderError::Cancelled)
    );
}
