use crate::{
    AnalyzerQueries,
    file::FileQueries,
    ide::{highlight::OccurrenceKind, semantic_tokens},
    query_tests::{
        imports_tests::{analyze, insert},
        with_standard_sources,
    },
};
use kagari_base::span::Span;
use kagari_hir::{
    imports::scope::NameResolution,
    imports::{
        BindingOrigin, DirectiveResolution, ImportKind, NamespaceId, ResolvedTarget,
        bindings::LookupOutcome,
    },
};
use kagari_sema::db::SemanticDb;
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::names::NameNamespace;
use std::sync::Arc;

#[test]
fn unit_constructor_navigation_keeps_the_value_winner_and_local_shadow() {
    let text = include_str!("../../tests/fixtures/unit-lookup.kgr");
    let mut sources = SourceDatabase::default();
    let file = insert(&mut sources, "root", text);
    let snapshot = Arc::new(analyze(&sources));
    let queries = snapshot.queries();
    let cancel = Default::default();
    let module = snapshot.module(file).unwrap();
    let checked = module.analyze(&cancel).unwrap();
    assert!(
        checked.diagnostics().is_empty(),
        "{:?}",
        checked.diagnostics()
    );
    let local = FileQueries::new(module, &cancel).unwrap();
    let import = text.find("Tag as").unwrap();
    let hits = queries.source_targets_at(file, import, &cancel).unwrap();
    let [ty, value] = hits.as_slice() else {
        panic!("{hits:?}")
    };
    assert!(matches!(ty.target, ResolvedTarget::Source(_)));
    assert!(matches!(value.target, ResolvedTarget::UnitConstructor(_)));
    assert_ne!(ty.target.source(), value.target.source());
    assert_eq!(
        queries.definition_location(file, import, &cancel).unwrap(),
        None
    );
    let record = text.find("T {}").unwrap();
    assert_eq!(
        queries
            .source_target_at(file, record, &cancel)
            .unwrap()
            .unwrap()
            .target,
        ty.target
    );
    let pattern = text.find("T } =>").unwrap();
    let reads = [
        pattern,
        text.find("T::<").unwrap(),
        text.rfind("T::<").unwrap(),
    ];
    for offset in reads {
        let hit = queries
            .source_target_at(file, offset, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(hit.namespace, NameNamespace::Value);
        assert_eq!(hit.target, value.target);
        let definition = local.definition_at(offset).unwrap();
        assert_eq!(definition.origin.range.start, text.find("Tag<T>").unwrap());
        assert_eq!(
            queries.definition_location(file, offset, &cancel).unwrap(),
            Some(definition.origin)
        );
    }
    let shadow = text.rfind("Local").unwrap();
    assert!(
        queries
            .source_targets_at(file, shadow, &cancel)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        local.definition_at(shadow).unwrap().origin.range.start,
        text.find("Local = T::<").unwrap()
    );
    let highlights = queries
        .document_highlights(file, pattern, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        highlights
            .iter()
            .filter(|site| site.kind == OccurrenceKind::Read)
            .map(|site| site.span.start)
            .collect::<Vec<_>>(),
        reads
    );
    let tokens = semantic_tokens::classify(
        module.source(),
        std::slice::from_ref(&snapshot),
        Span::new(pattern, text.len()),
        |_| false,
        &cancel,
    )
    .unwrap();
    let style = |offset| {
        tokens
            .iter()
            .find(|t| t.span.start == offset)
            .unwrap()
            .style
            .kind
    };
    assert_eq!(style(pattern), semantic_tokens::Kind::Struct);
    assert_eq!(style(shadow), semantic_tokens::Kind::Variable);
}

#[test]
fn grouped_directives_keep_leaf_root_ranges_and_explicit_aliases() {
    let mut sources = SourceDatabase::default();
    insert(&mut sources, "m", "pub mod nested;");
    let leaf = insert(
        &mut sources,
        "m::nested",
        "pub fn value() -> i32 { 7 } pub struct Data {} pub enum Choice<T> { Ready(T) }",
    );
    let text = "// 中文😀\r\nuse pkg::m::{nested::value as v, nested::Data};\r\nuse pkg::m; fn main(x: m::nested::Data) -> i32 { m::nested::value() + v() }\r\nfn ready() -> i32 { match m::nested::Choice<i32>::Ready(7) { m::nested::Choice::Ready(value) => value } }";
    let root = insert(&mut sources, "root", text);
    let snapshot = analyze(&sources);
    let queries = snapshot.queries();
    assert!(queries.navigation.borrow().is_empty());
    let cancel = kagari_base::cancellation::CancellationToken::default();
    cancel.cancel();
    assert!(
        crate::navigation::NavigationIndex::build(snapshot.module(root).unwrap(), &cancel).is_err()
    );
    assert!(
        snapshot.check_program(root, &Default::default()).is_ok(),
        "{:?}",
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    assert!(queries.navigation.borrow().is_empty());
    let imports = &snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .names
        .imports;
    assert_eq!(imports.directives.len(), 3);
    let [first, second, third] = imports.directives.as_slice() else {
        unreachable!()
    };
    assert!(matches!(&first.kind, ImportKind::Named { alias: Some(name) } if name.as_str() == "v"));
    assert!(matches!(second.kind, ImportKind::Named { alias: None }));
    assert!(matches!(third.kind, ImportKind::Named { alias: None }));
    let first_leaf = first.span.expect("written leaf site").range;
    let second_leaf = second.span.expect("written leaf site").range;
    assert_eq!(
        &text[first_leaf.start..first_leaf.end],
        "nested::value as v"
    );
    assert_eq!(&text[second_leaf.start..second_leaf.end], "nested::Data");
    assert_eq!(first.root_span, second.root_span);
    let use_tree = first.root_span.expect("written use-tree site").range;
    assert_eq!(
        &text[use_tree.start..use_tree.end],
        "pkg::m::{nested::value as v, nested::Data}"
    );
    for path in [
        "m::nested::Data",
        "m::nested::value()",
        "m::nested::Choice<i32>::Ready",
    ] {
        let offset = text.rfind(path).unwrap();
        let root_hit = queries
            .source_target_at(root, offset, &Default::default())
            .unwrap()
            .unwrap();
        assert!(
            matches!(root_hit.target, ResolvedTarget::Namespace(NamespaceId::Module(ref unit)) if snapshot.module_graph().catalog.module_for_unit(unit).unwrap().path_eq(&["m"]))
        );
        let child = queries
            .source_target_at(root, offset + "m::".len(), &Default::default())
            .unwrap()
            .unwrap();
        assert!(
            matches!(child.target, ResolvedTarget::Namespace(NamespaceId::Module(ref unit)) if snapshot.module_graph().catalog.module_for_unit(unit).unwrap().path_eq(&["m", "nested"]))
        );
        let target = queries
            .source_target_at(root, offset + "m::nested::".len(), &Default::default())
            .unwrap()
            .unwrap();
        assert!(
            matches!(target.target, ResolvedTarget::Source(ref source) if source.unit.file == leaf)
        );
        assert!(matches!(
            target.via.first(),
            Some(BindingOrigin::NamedImport(_))
        ));
    }
    let member = text.find("::Ready(7)").unwrap() + "::".len();
    let target = queries
        .source_target_at(root, member, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(target.namespace, NameNamespace::Value);
    assert!(
        matches!(target.target, ResolvedTarget::Source(ref source) if source.unit.file == leaf)
    );
    assert!(matches!(
        target.via.first(),
        Some(BindingOrigin::NamedImport(_))
    ));
    let analysis = snapshot.module(root).unwrap();
    let sites = crate::sites::SourceSites::build(
        &analysis
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered,
        &analysis.syntax(),
        &Default::default(),
    )
    .unwrap();
    for (slot, tokens) in [
        vec!["pkg", "m", "nested", "value"],
        vec!["pkg", "m", "nested", "Data"],
        vec!["pkg", "m"],
    ]
    .into_iter()
    .enumerate()
    {
        let sites = &sites.imports[slot];
        assert_eq!(sites.len(), tokens.len());
        for ((_, span), token) in sites.iter().zip(tokens) {
            assert_eq!(&text[span.start..span.end], token);
            let hit = queries
                .source_target_at(root, span.start, &Default::default())
                .unwrap()
                .unwrap();
            match token {
                "pkg" => {
                    let ResolvedTarget::Namespace(namespace @ NamespaceId::InstalledPrefix(_)) =
                        hit.target
                    else {
                        panic!("expected an implicit package root, got {hit:?}");
                    };
                    let identity = snapshot
                        .module_graph()
                        .catalog
                        .module_for_namespace(&namespace)
                        .unwrap();
                    assert_eq!(identity.package().as_str(), "pkg");
                    assert!(identity.is_root());
                    assert_eq!(hit.namespace, NameNamespace::Type);
                    assert!(
                        queries
                            .module_documentation_at(root, span.start, &Default::default())
                            .unwrap()
                            .is_none()
                    );
                }
                "m" | "nested" => assert!(matches!(hit.target,
                    ResolvedTarget::Namespace(NamespaceId::Module(ref unit))
                        if snapshot.module_graph().catalog.module_for_unit(unit).unwrap().path_eq(if token == "m" { &["m"] } else { &["m", "nested"] }))),
                _ => assert!(matches!(hit.target,
                    ResolvedTarget::Source(ref source) if source.unit.file == leaf)),
            }
        }
    }
    let grouped_root = text.find("pkg::m").unwrap() + "pkg::".len();
    assert!(
        queries
            .module_documentation_at(root, grouped_root, &Default::default())
            .unwrap()
            .is_some()
    );
    let indexes = queries.navigation.borrow();
    assert_eq!(indexes.len(), 1);
    let index = indexes.get(&root).unwrap();
    assert!(std::ptr::eq(
        index.analysis().lowered(),
        snapshot.module(root).unwrap().lowered()
    ));
}

#[test]
fn repeated_super_prefixes_keep_physical_sites_when_root_underflows() {
    let mut sources = SourceDatabase::default();
    let tree = insert(
        &mut sources,
        "tree",
        "pub mod middle; pub fn value() -> i32 { 7 }",
    );
    insert(&mut sources, "tree::middle", "pub mod leaf;");
    let text = "// 中文😀\r\nuse super::super::{value as v, middle::leaf as current};\r\nuse super::super::super::super::value as missing;\r\nfn main() -> i32 { v() }";
    let file = insert(&mut sources, "tree::middle::leaf", text);
    let snapshot = analyze(&sources);
    let facts = &snapshot
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .names
        .imports;
    let queries = snapshot.queries();
    assert_eq!(facts.directives.len(), 3);
    assert_eq!(
        facts
            .diagnostics
            .iter()
            .map(|d| d.kind.clone())
            .collect::<Vec<_>>(),
        [DiagnosticKind::UnknownName {
            name: "super::super::super::super::value".into()
        }]
    );
    assert!(snapshot.check_program(file, &Default::default()).is_err());
    let analysis = snapshot.module(file).unwrap();
    let sites = crate::sites::SourceSites::build(
        &analysis
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered,
        &analysis.syntax(),
        &Default::default(),
    )
    .unwrap();
    for (slot, expected) in [
        vec!["super", "super", "value"],
        vec!["super", "super", "middle", "leaf"],
        vec!["super", "super", "super", "super", "value"],
    ]
    .into_iter()
    .enumerate()
    {
        let sites = &sites.imports[slot];
        assert_eq!(sites.len(), expected.len());
        for (index, ((_, span), token)) in sites.iter().zip(expected).enumerate() {
            assert_eq!(&text[span.start..span.end], token);
            if slot == 2 && index > 2 {
                assert!(
                    queries
                        .source_targets_at(file, span.start, &Default::default())
                        .unwrap()
                        .is_empty(),
                    "underflow must not resolve at {span:?}"
                );
                continue;
            }
            let hit = queries
                .source_target_at(file, span.start, &Default::default())
                .unwrap()
                .unwrap();
            if slot == 2 && index == 2 {
                let ResolvedTarget::Namespace(namespace @ NamespaceId::InstalledPrefix(_)) =
                    hit.target
                else {
                    panic!("third super must reach the implicit package root: {hit:?}");
                };
                let identity = snapshot
                    .module_graph()
                    .catalog
                    .module_for_namespace(&namespace)
                    .unwrap();
                assert_eq!(identity.package().as_str(), "pkg");
                assert!(identity.is_root());
            } else if slot == 0 && index == 2 {
                assert!(matches!(hit.target,
                    ResolvedTarget::Source(ref source) if source.unit.file == tree));
            } else {
                let expected_path = match index {
                    0 | 2 => vec!["tree", "middle"],
                    1 => vec!["tree"],
                    3 => vec!["tree", "middle", "leaf"],
                    _ => unreachable!(),
                };
                assert!(matches!(hit.target,
                    ResolvedTarget::Namespace(NamespaceId::Module(ref unit))
                        if snapshot.module_graph().catalog.module_for_unit(unit).unwrap().path_eq(&expected_path)));
            }
        }
    }
    let call = queries
        .source_target_at(file, text.rfind("v()").unwrap(), &Default::default())
        .unwrap()
        .unwrap();
    assert!(matches!(call.target, ResolvedTarget::Source(ref source) if source.unit.file == tree));
    assert!(
        matches!(call.via.first(), Some(BindingOrigin::NamedImport(id)) if id == &facts.directives[0].id)
    );
    for namespace in NameNamespace::ALL {
        assert!(facts.scope.lookup("missing", namespace).is_none());
    }
}

#[test]
fn recovered_grouped_imports_keep_prefix_sites_without_manufacturing_terminal_hits() {
    let mut sources = SourceDatabase::default();
    let tree = insert(&mut sources, "tree", "pub mod leaf;");
    let leaf = insert(&mut sources, "tree::leaf", "pub fn value() {}");
    let text = "// 中文😀\r\nuse pkg::tree::{leaf as , missing::};";
    let root = insert(&mut sources, "root", text);
    let snapshot = analyze(&sources);
    let analysis = snapshot.module(root).unwrap();
    let diagnostics = analysis.analyze(&Default::default()).unwrap().diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::ExpectedUseAlias)
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::ExpectedUseTree)
    );
    assert!(diagnostics.iter().any(
        |d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "pkg::tree::missing")
    ));
    let queries = snapshot.queries();
    for (marker, expected) in [("tree::{", tree), ("leaf as", leaf)] {
        let hit = queries
            .source_target_at(root, text.find(marker).unwrap(), &Default::default())
            .unwrap()
            .unwrap();
        assert!(
            matches!(hit.target, ResolvedTarget::Namespace(NamespaceId::Module(unit)) if unit.file == expected)
        );
    }
    assert!(
        queries
            .source_targets_at(root, text.find("missing::").unwrap(), &Default::default())
            .unwrap()
            .is_empty()
    );
    assert!(snapshot.check_program(root, &Default::default()).is_err());
}

#[test]
fn equal_glob_targets_keep_origins_and_absent_categories_release_fallback() {
    let mut sources = SourceDatabase::default();
    insert(&mut sources, "library", "pub fn value() -> i32 { 7 }");
    insert(&mut sources, "left", "pub use pkg::library::value;");
    insert(&mut sources, "right", "pub use pkg::library::value;");
    let text = "use pkg::left::*; use pkg::right::*; fn main() -> i32 { value() } fn shadow(value: i32) -> i32 { value }";
    let root = insert(&mut sources, "root", text);
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    assert!(snapshot.check_program(root, &Default::default()).is_ok());
    let hit = snapshot
        .queries()
        .source_target_at(root, text.rfind("value()").unwrap(), &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(
        hit.via
            .iter()
            .filter(|origin| matches!(origin, BindingOrigin::GlobImport(_)))
            .count(),
        2
    );
    assert!(
        snapshot
            .queries()
            .source_targets_at(root, text.rfind("value }").unwrap(), &Default::default())
            .unwrap()
            .is_empty()
    );
    let broken_text = "use pkg::left::missing as value; use pkg::right::*; use missing::Option; fn main() -> i32 { value() }";
    let broken = insert(&mut sources, "broken", broken_text);
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let imports = &snapshot
        .module(broken)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .names
        .imports;
    assert!(matches!(
        imports.scope.lookup("value", NameNamespace::Value),
        Some(NameResolution::Unique(_))
    ));
    assert!(matches!(
        imports.scope.lookup("Option", NameNamespace::Type),
        Some(NameResolution::Unique(_))
    ));
    assert!(matches!(&imports.directives[0].resolution,
        DirectiveResolution::Named(outcomes) if outcomes.types == LookupOutcome::Absent && outcomes.values == LookupOutcome::Absent));
    assert!(snapshot.check_program(broken, &Default::default()).is_err());
    assert!(
        imports
            .dependencies
            .iter()
            .any(|module| { module.path_eq(&["left"]) })
    );
    assert!(
        snapshot
            .queries()
            .source_target_at(
                broken,
                broken_text.rfind("value()").unwrap(),
                &Default::default()
            )
            .unwrap()
            .is_some()
    );
}
