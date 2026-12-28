use crate::{
    hir::item::module::ImportLeaf,
    imports::{
        InstalledPrefixId, LocalName, ModuleGraph, ModuleOrderError, NamespaceId, ResolvedTarget,
        SourceItem, SourceUnit,
        catalog::{LookupContext, LookupResult, NamespaceResult},
        declared::DeriveRequest,
    },
    lower::lower_module,
};
use kagari_base::{
    identity::{DefinitionKind, ModuleIdentity},
    span::Span,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
};
use kagari_syntax::parser::{ParseOptions, parse};
use kagari_types::{language::Protocol, names::NameNamespace};
use std::sync::Arc;

#[test]
fn derive_participation_can_change_on_the_same_lowering() {
    let cancel = Default::default();
    let app = ModuleIdentity::new("app", ["key"]).unwrap();
    let core = Protocol::Hash.module();
    let key = lower_module(
        &SourceFile::new_in_module("key", "#[derive(Hash)] struct Key {}", app.clone()).unwrap(),
    );
    let hash = lower_module(&SourceFile::new_in_module("hash", "", core.clone()).unwrap());
    let requests = Arc::from([DeriveRequest {
        owner: SourceItem::Struct(key.module.headers.structs[0].id),
        protocol: Protocol::Hash,
        site: Span::new(9, 13),
    }]);
    let mut graph = ModuleGraph::build([&key, &hash], &cancel).unwrap();
    for list in [Some(&requests), None] {
        graph = ModuleGraph::build_with_limits(
            [(&key, list), (&hash, None)],
            &Default::default(),
            &cancel,
            None,
            None,
            Some(&graph.catalog),
        )
        .unwrap();
        assert_eq!(
            graph
                .reachable_order(&app, &cancel)
                .unwrap()
                .contains(&core),
            list.is_some()
        );
    }
    // An anonymous module import already establishes participation,
    // without introducing a lexical binding for a Core declaration.
    let imported = lower_module(
        &SourceFile::new_in_module(
            "key",
            "#[derive(Hash)] struct Key {} use core::hash as _;",
            app.clone(),
        )
        .unwrap(),
    );
    let requests = Arc::from([DeriveRequest {
        owner: SourceItem::Struct(imported.module.headers.structs[0].id),
        ..requests[0]
    }]);
    let scope = PackageScope {
        dependency_aliases: [("core".into(), core.package().clone())].into(),
        ..Default::default()
    };
    let packages = PackageEnvironment::new(
        [
            (app.package().clone(), scope),
            (core.package().clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let build = |list, prior| {
        ModuleGraph::build_with_limits(
            [(&imported, list), (&hash, None)],
            &packages,
            &cancel,
            None,
            None,
            prior,
        )
        .unwrap()
    };
    let initial = build(None, None);
    assert!(
        initial
            .reachable_order(&app, &cancel)
            .unwrap()
            .contains(&core)
    );
    let warm = build(Some(&requests), Some(&initial.catalog));
    let cold = build(Some(&requests), None);
    assert_eq!(
        warm.node(&app).unwrap().dependencies(),
        cold.node(&app).unwrap().dependencies()
    );
    assert_eq!(warm.work.module_visits, 0);
}

#[test]
fn catalog_checks_exact_source_units_and_actual_prefix_membership() {
    let identity = ModuleIdentity::new("test", ["same"]).unwrap();
    let lowered = lower_module(
        &SourceFile::new_in_module("same", "pub fn value() {}", identity.clone()).unwrap(),
    );

    let late = ModuleIdentity::new("test", ["not_installed"]).unwrap();
    let cancel = Default::default();
    let graph = ModuleGraph::build([&lowered], &cancel).unwrap();
    let foreign = ModuleGraph::build([&lowered], &cancel).unwrap();
    let unit = graph.catalog.source_unit(&identity).unwrap();
    let foreign_unit = foreign.catalog.source_unit(&identity).unwrap();
    assert_eq!(unit.file, foreign_unit.file);
    assert_eq!(unit.revision, foreign_unit.revision);
    assert_eq!(unit.arena, foreign_unit.arena);
    assert_ne!(unit, foreign_unit);
    assert!(unit.matches(&lowered, &graph.catalog));
    assert!(!foreign_unit.matches(&lowered, &graph.catalog));
    assert!(graph.imports_for(&foreign_unit).is_none());
    assert!(graph.catalog.module_for_unit(&foreign_unit).is_none());
    assert_eq!(
        graph.reachable_order(&late, &cancel),
        Err(ModuleOrderError::Missing(late))
    );

    let ctx = LookupContext::new(&unit);
    let root = graph
        .catalog
        .absolute(&ctx, &["crate"], NameNamespace::Type, &cancel)
        .unwrap()
        .hit()
        .unwrap();
    let ResolvedTarget::Namespace(prefix @ NamespaceId::InstalledPrefix(_)) = root.target else {
        panic!("expected an installed package root");
    };
    let package = ModuleIdentity::root(identity.package().clone());
    assert_eq!(graph.catalog.module_for_namespace(&prefix), Some(&package));
    assert!(graph.node(&package).is_none());
    assert_eq!(
        foreign
            .catalog
            .namespace_of(&LookupContext::new(&foreign_unit), &root.target, &cancel)
            .unwrap(),
        NamespaceResult::StaleSource
    );
    assert_eq!(
        graph
            .catalog
            .lookup_member(
                &LookupContext::new(&foreign_unit),
                &NamespaceId::Module(unit),
                "value",
                NameNamespace::Value,
                &cancel
            )
            .unwrap(),
        LookupResult::StaleSource
    );

    let uninstalled = NamespaceId::InstalledPrefix(InstalledPrefixId {
        anchor: unit,
        depth: 1,
    });
    assert!(graph.catalog.module_for_namespace(&uninstalled).is_none());
    assert_eq!(
        graph
            .catalog
            .namespace_of(&ctx, &ResolvedTarget::Namespace(uninstalled), &cancel)
            .unwrap(),
        NamespaceResult::NotNamespace
    );
    assert_eq!(
        graph
            .catalog
            .lookup_member(&ctx, &uninstalled, "value", NameNamespace::Value, &cancel)
            .unwrap(),
        LookupResult::NotNamespace
    );
    assert!(graph.catalog.source_declarations(&unit).is_some());
    assert!(graph.catalog.source_declarations(&foreign_unit).is_none());
}

#[test]
fn recovered_import_leaves_preserve_names_and_physical_sites() {
    for (text, path, syntax_error, leaf) in [
        ("use ;", "", Some(DiagnosticKind::ExpectedUseTree), ""),
        (
            "use a as ;",
            "a",
            Some(DiagnosticKind::ExpectedUseAlias),
            "a as",
        ),
        (
            "use a::;",
            "a",
            Some(DiagnosticKind::ExpectedUseTree),
            "a::",
        ),
        ("use {};", "", None, "{}"),
        ("use a::{};", "a", None, "a::{}"),
    ] {
        let source = SourceFile::new("recovery", text);
        let parsed = parse(&source, ParseOptions::default(), &Default::default())
            .expect("fresh cancellation token");
        assert_eq!(
            parsed
                .diagnostics()
                .iter()
                .map(|d| d.kind.clone())
                .collect::<Vec<_>>(),
            syntax_error.into_iter().collect::<Vec<_>>(),
            "{text}"
        );
        for diagnostic in parsed.diagnostics().iter() {
            let span = diagnostic.span.unwrap();
            assert_eq!(span.start, text.len() - 1);
            assert_eq!(span.end, text.len());
        }
        let lowered = lower_module(&source);
        let imports = lowered.module.imports_with_sites().collect::<Vec<_>>();
        let [(import, site)] = imports.as_slice() else {
            panic!("one recovered leaf expected for {text}");
        };
        assert_eq!(
            import.path.segments().as_slice(),
            if path.is_empty() { vec![] } else { vec![path] }
        );
        assert_eq!(import.local_name(), (!path.is_empty()).then_some(path));
        assert!(matches!(import.kind, ImportLeaf::Named { alias: None }));
        assert_eq!(site.root, site.leaf);
        assert_eq!(&text[site.leaf.start..site.leaf.end], leaf);
        if text == "use ;" {
            assert_eq!(site.leaf, Span::new(4, 4));
        }

        let graph = ModuleGraph::build([&lowered], &Default::default()).unwrap();
        let facts = graph
            .imports_for(&graph.catalog.unit_for_lowering(&lowered).unwrap())
            .unwrap();
        let [directive] = facts.directives.as_slice() else {
            panic!("one recovered directive expected for {text}");
        };
        assert_eq!(directive.span, source.span(site.leaf));
        assert_eq!(directive.root_span, source.span(site.root));
        assert_eq!(
            facts
                .diagnostics
                .iter()
                .map(|d| d.kind.clone())
                .collect::<Vec<_>>(),
            [DiagnosticKind::UnknownName { name: path.into() }]
        );
        assert_eq!(facts.diagnostics[0].span, Some(site.leaf));
        for namespace in NameNamespace::ALL {
            assert!(facts.scope.lookup(path, namespace).is_none());
        }
    }
}

#[test]
fn duplicate_logical_modules_keep_source_units_and_reject_absolute_lookup() {
    let left = lower_module(&SourceFile::new(
        "same",
        "fn left() -> i32 { 1 } use missing::one;",
    ));
    let right = lower_module(&SourceFile::new(
        "same",
        "fn right() -> i32 { 2 } use missing::two;",
    ));
    let cancel = Default::default();
    let source = SourceFile::new("other", "fn f() -> i32 { 1 }");
    let other = lower_module(&source);
    let next = lower_module(&source);
    let repeated = ModuleGraph::build([&other, &left, &left], &cancel).unwrap();
    assert!(
        repeated
            .rebind_functions([(&other, &next)], &cancel)
            .unwrap()
            .is_none()
    );

    let graph = ModuleGraph::build([&left, &right], &cancel).unwrap();
    for (lowered, own, other) in [(&left, "left", "right"), (&right, "right", "left")] {
        let unit = graph.catalog.unit_for_lowering(lowered).unwrap();
        let facts = graph.imports_for(&unit).unwrap();
        assert_eq!(facts.directives[0].id.unit, unit);
        assert!(facts.scope.lookup(own, NameNamespace::Value).is_some());
        assert!(facts.scope.lookup(other, NameNamespace::Value).is_none());
        let table = &graph.catalog.namespaces[&NamespaceId::Module(unit)];
        assert!(Arc::ptr_eq(&facts.scope, &table.names));
        let duplicate = facts
            .diagnostics
            .iter()
            .find(|d| matches!(d.kind, DiagnosticKind::DuplicateDeclaration { .. }))
            .unwrap();
        assert_eq!((duplicate.span, duplicate.related()), (None, None));
    }
    assert!(matches!(
        graph.reachable_order(left.source.module_identity(), &Default::default()),
        Err(ModuleOrderError::InvalidImports(_))
    ));
    let importer = graph.catalog.unit_for_lowering(&left).unwrap();
    let ctx = LookupContext::new(&importer);
    let path = [left.source.module_identity().package().as_str(), "left"];
    assert!(matches!(
        graph
            .catalog
            .absolute(&ctx, &path, NameNamespace::Type, &Default::default())
            .unwrap(),
        LookupResult::Ambiguous(_)
    ));
}

#[test]
fn relowered_same_revision_targets_are_stale_and_strong_collisions_do_not_filter_to_a_winner() {
    let source = SourceFile::new(
        "same",
        "pub struct Data; pub fn value() -> i32 { 1 } fn value() -> i32 { 2 }",
    );
    let first = lower_module(&source);
    let second = lower_module(&source);

    let importer = lower_module(&SourceFile::new("other", ""));
    let old = ModuleGraph::build([&first, &importer], &Default::default()).unwrap();
    let new = ModuleGraph::build([&second, &importer], &Default::default()).unwrap();
    let old_importer = old.catalog.unit_for_lowering(&importer).unwrap();
    let new_importer = new.catalog.unit_for_lowering(&importer).unwrap();
    let ctx = LookupContext::new(&old_importer);
    let current_ctx = LookupContext::new(&new_importer);
    let old_unit = old.catalog.unit_for_lowering(&first).unwrap();
    let ns = NamespaceId::Module(old_unit);
    let current_unit = new.catalog.unit_for_lowering(&second).unwrap();
    assert_eq!(current_unit.file, old_unit.file);
    assert_eq!(current_unit.revision, old_unit.revision);
    assert_ne!(current_unit.arena, old_unit.arena);
    let wrong_arena = SourceUnit {
        arena: old_unit.arena,
        ..current_unit
    };
    assert!(new.catalog.module_for_unit(&wrong_arena).is_none());
    let LookupResult::Found(hit) = old
        .catalog
        .lookup_member(&ctx, &ns, "Data", NameNamespace::Type, &Default::default())
        .unwrap()
    else {
        panic!("public type")
    };
    let constructor = old
        .catalog
        .lookup_member(&ctx, &ns, "Data", NameNamespace::Value, &Default::default())
        .unwrap()
        .hit()
        .unwrap();
    assert_eq!(constructor.namespace, NameNamespace::Value);
    assert_eq!(constructor.via, hit.via);
    assert_eq!(constructor.target.source(), hit.target.source());
    assert_eq!(
        old.catalog
            .namespace_of(&ctx, &constructor.target, &Default::default())
            .unwrap(),
        NamespaceResult::NotNamespace
    );
    assert_eq!(
        new.catalog
            .namespace_of(&current_ctx, &constructor.target, &Default::default())
            .unwrap(),
        NamespaceResult::StaleSource
    );
    assert_eq!(
        new.catalog
            .namespace_of(&current_ctx, &hit.target, &Default::default())
            .unwrap(),
        NamespaceResult::StaleSource
    );
    assert_eq!(
        new.catalog
            .lookup_member(
                &current_ctx,
                &ns,
                "Data",
                NameNamespace::Type,
                &Default::default()
            )
            .unwrap(),
        LookupResult::StaleSource
    );
    assert!(matches!(
        old.catalog
            .lookup_member(
                &ctx,
                &ns,
                "value",
                NameNamespace::Value,
                &Default::default()
            )
            .unwrap(),
        LookupResult::Ambiguous(_)
    ));
    let declarations = old.catalog.source_declarations(&old_unit).unwrap();
    for (slot, function) in first.module.headers.functions.iter().enumerate() {
        let id = declarations
            .member(
                declarations.root(),
                DefinitionKind::Function,
                "value",
                slot as u32,
            )
            .unwrap();
        assert_eq!(id.occurrence(), Some(slot as u32));
        assert_eq!(
            Some(id),
            declarations.definition(SourceItem::Function(function.id))
        );
    }
    let facts = old.imports_for(&old_unit).unwrap();
    assert!(
        facts
            .scope
            .entries
            .contains_key(&LocalName::new("value").unwrap())
    );
}
