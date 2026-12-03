use crate::{
    analysis::AnalysisDatabase,
    hir::item::module::ImportLeaf,
    imports::{
        InstalledPrefixId, LocalName, ModuleGraph, ModuleOrderError, NamespaceId, ResolvedTarget,
        SourceUnit,
        catalog::{LookupContext, LookupResult, NamespaceResult},
        tests::{analyze, insert},
    },
    lower::lower_module,
    resolver::resolved::DeclarationNames,
    tests::with_standard_sources,
};
use kagari_common::{
    identity::{ModuleIdentity, map::DefinitionContext, metadata::DefinitionMetadata},
    span::Span,
};
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceDatabase,
};
use kagari_std_source::LIBRARY;
use kagari_stdlib::namespaces;
use kagari_syntax::parser::{ParseOptions, parse};
use kagari_types::declaration::names::NameNamespace;
use std::sync::Arc;

#[test]
fn catalog_checks_exact_source_units_and_actual_prefix_membership() {
    let identity = ModuleIdentity::new("test", ["same"]).unwrap();
    let lowered = lower_module(
        &SourceFile::new_in_module("same", "pub fn value() {}", identity.clone()).unwrap(),
    );
    let context = DefinitionContext::new().unwrap();
    let late = ModuleIdentity::new("test", ["not_installed"]).unwrap();
    context.intern_root(&late).unwrap();
    let cancel = Default::default();
    let graph = ModuleGraph::build([&lowered], &context, &cancel).unwrap();
    let foreign = ModuleGraph::build([&lowered], &context, &cancel).unwrap();
    assert_eq!(
        graph.catalog.definitions().id(),
        foreign.catalog.definitions().id()
    );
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
        .absolute(&ctx, &["crate".into()], NameNamespace::Type, &cancel)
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
    let imports = graph.imports_for(&unit).unwrap().clone();
    let names = DeclarationNames {
        items: imports.scope.clone(),
        imports,
        catalog: graph.catalog.clone(),
    };
    assert!(
        DefinitionMetadata::checked(
            graph.catalog.definitions.clone(),
            names.clone(),
            &Default::default()
        )
        .is_ok()
    );
    let foreign_declarations = DefinitionContext::new().unwrap().snapshot();
    assert!(
        DefinitionMetadata::checked(foreign_declarations, names.clone(), &Default::default())
            .is_err()
    );
    let mixed = DeclarationNames {
        catalog: foreign.catalog.clone(),
        ..names
    };
    assert!(
        DefinitionMetadata::checked(
            graph.catalog.definitions.clone(),
            mixed,
            &Default::default()
        )
        .is_err()
    );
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
        let [import] = lowered.module.imports.as_slice() else {
            panic!("one recovered leaf expected for {text}");
        };
        assert_eq!(
            import.segments,
            if path.is_empty() { vec![] } else { vec![path] }
        );
        assert_eq!(import.local_name(), (!path.is_empty()).then_some(path));
        assert!(matches!(import.kind, ImportLeaf::Named { alias: None }));
        assert_eq!(import.root_span, import.span);
        assert_eq!(&text[import.span.start..import.span.end], leaf);
        if text == "use ;" {
            assert_eq!(import.span, Span::new(4, 4));
        }

        let graph = ModuleGraph::build(
            [&lowered],
            &DefinitionContext::new().unwrap(),
            &Default::default(),
        )
        .unwrap();
        let facts = graph
            .imports_for(&graph.catalog.unit_for_lowering(&lowered).unwrap())
            .unwrap();
        let [directive] = facts.directives.as_slice() else {
            panic!("one recovered directive expected for {text}");
        };
        assert_eq!(directive.span, source.span(import.span));
        assert_eq!(directive.root_span, source.span(import.root_span));
        assert_eq!(
            facts
                .diagnostics
                .iter()
                .map(|d| d.kind.clone())
                .collect::<Vec<_>>(),
            [DiagnosticKind::UnknownName { name: path.into() }]
        );
        assert_eq!(facts.diagnostics[0].span, Some(import.span));
        for namespace in NameNamespace::ALL {
            assert!(facts.scope.lookup(path, namespace).is_none());
        }
    }
}

#[test]
fn authored_prelude_reexport_keeps_its_physical_import_site() {
    let mut sources = SourceDatabase::default();
    let text = "use std::prelude::Some;";
    let root = insert(&mut sources, "root", text);
    let snapshot = AnalysisDatabase::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let graph = snapshot.module_graph();
    let owner = namespaces::type_owner("Option");
    let prelude = LIBRARY.offered_preludes().next().unwrap().unwrap();
    let provider = graph.node(&prelude).unwrap();
    let analysis = snapshot.file(provider.file).unwrap();
    let name = LocalName::new("Some").unwrap();
    let reexport = provider
        .imports
        .directives
        .iter()
        .find(|directive| directive.segments == ["core", "option", "Option", "Some"])
        .expect("authored re-export of Option::Some");
    let site = reexport.span.unwrap();
    assert_eq!(site.file, analysis.source().id());
    assert_eq!(
        &analysis.source().text()[site.range.start..site.range.end],
        "Some"
    );
    let path = reexport.root_span.unwrap();
    assert_eq!(
        &analysis.source().text()[path.range.start..path.range.end],
        "core::option::Option::{None, Some}"
    );
    let target = reexport.resolution.target().expect("resolved re-export");
    assert!(
        matches!(target, ResolvedTarget::Source(source) if graph.catalog.module_for_unit(&source.unit) == Some(&owner))
    );
    let [binding] = provider.imports.scope.entries[&name][NameNamespace::Value]
        .strong
        .as_slice()
    else {
        panic!("one re-export binding");
    };
    assert_eq!(binding.resolution.target(), Some(target));
    assert_eq!(binding.location, reexport.span);

    let imported = snapshot.file(root).unwrap();
    let [written] = imported
        .result()
        .facts()
        .names
        .imports
        .directives
        .as_slice()
    else {
        panic!("one written import");
    };
    assert_eq!(written.resolution.target(), Some(target));
    let site = imported.source().span(Span::new(4, text.len() - 1));
    assert!(site.is_some());
    assert_eq!(written.span, site);
    assert_eq!(written.root_span, site);
    assert!(imported.result().diagnostics().is_empty());
}

#[test]
fn unused_leaf_imports_keep_facade_and_implementation_dependencies() {
    let mut sources = SourceDatabase::default();
    insert(&mut sources, "library", "pub fn value() -> i32 { 1 }");
    insert(&mut sources, "facade", "pub use pkg::library::value;");
    let root = insert(
        &mut sources,
        "root",
        "use pkg::facade::value as _; fn main() {}",
    );
    let snapshot = analyze(&sources);
    let imports = &snapshot.file(root).unwrap().result().facts().names.imports;
    for namespace in NameNamespace::ALL {
        for name in ["_", "value"] {
            assert!(imports.scope.lookup(name, namespace).is_none());
        }
    }
    for name in ["facade", "library"] {
        assert!(
            imports.directives[0]
                .direct_dependencies
                .iter()
                .any(|module| module.path_eq(&[name]))
        );
        assert!(
            imports
                .dependencies
                .iter()
                .any(|module| { module.path_eq(&[name]) })
        );
    }
    assert!(snapshot.check_program(root, &Default::default()).is_ok());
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
    let graph = ModuleGraph::build(
        [&left, &right],
        &DefinitionContext::new().unwrap(),
        &Default::default(),
    )
    .unwrap();
    for (lowered, own, other) in [(&left, "left", "right"), (&right, "right", "left")] {
        let unit = graph.catalog.unit_for_lowering(lowered).unwrap();
        let facts = graph.imports_for(&unit).unwrap();
        assert_eq!(facts.directives[0].id.unit, unit);
        assert!(facts.scope.lookup(own, NameNamespace::Value).is_some());
        assert!(facts.scope.lookup(other, NameNamespace::Value).is_none());
        let table = &graph.catalog.namespaces[&NamespaceId::Module(unit)];
        assert!(Arc::ptr_eq(&facts.scope, &table.names));
        assert!(facts.diagnostics.iter().any(|d| matches!(
            d.kind,
            kagari_source::diagnostic::DiagnosticKind::DuplicateDeclaration { .. }
        )));
    }
    assert!(matches!(
        graph.reachable_order(left.source.module_identity(), &Default::default()),
        Err(ModuleOrderError::InvalidImports(_))
    ));
    let importer = graph.catalog.unit_for_lowering(&left).unwrap();
    let ctx = LookupContext::new(&importer);
    let path = [
        left.source.module_identity().package().as_str().to_owned(),
        "left".into(),
    ];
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
        "pub struct Data {} pub fn value() -> i32 { 1 } fn value() -> i32 { 2 }",
    );
    let first = lower_module(&source);
    let second = lower_module(&source);
    let definitions = DefinitionContext::new().unwrap();
    let importer = lower_module(&SourceFile::new("other", ""));
    let old = ModuleGraph::build([&first, &importer], &definitions, &Default::default()).unwrap();
    let new = ModuleGraph::build([&second, &importer], &definitions, &Default::default()).unwrap();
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
    let facts = old.imports_for(&old_unit).unwrap();
    assert!(
        facts
            .scope
            .entries
            .contains_key(&LocalName::new("value").unwrap())
    );
}
