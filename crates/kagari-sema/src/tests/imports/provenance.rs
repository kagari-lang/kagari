use crate::{
    db::SemanticDb,
    tests::{
        imports::{analyze, insert},
        with_standard_sources,
    },
};
use kagari_base::span::Span;
use kagari_hir::imports::ResolvedTarget;
use kagari_source::source_database::SourceDatabase;
use kagari_std_source::LIBRARY;
use kagari_types::names::NameNamespace;

#[test]
fn authored_prelude_reexport_keeps_its_physical_import_site() {
    let mut sources = SourceDatabase::default();
    let text = "use std::prelude::Some;";
    let root = insert(&mut sources, "root", text);
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let graph = snapshot.module_graph();
    let owner = kagari_types::language::binding::option_declaration()
        .module()
        .clone();
    let prelude = LIBRARY.offered_preludes().next().unwrap().unwrap();
    let provider = graph.node(&prelude).unwrap();
    let analysis = snapshot.module(provider.file).unwrap();
    let reexport = provider
        .imports
        .directives
        .iter()
        .find(|directive| {
            directive.path.segments().as_slice() == ["core", "option", "Option", "Some"]
        })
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
    let [binding] = provider
        .imports
        .scope
        .entry("Some", NameNamespace::Value)
        .unwrap()
        .strong
        .as_slice()
    else {
        panic!("one re-export binding");
    };
    assert_eq!(binding.resolution.target(), Some(target));
    assert_eq!(binding.location, reexport.span);

    let imported = snapshot.module(root).unwrap();
    let [written] = imported
        .analyze(&Default::default())
        .unwrap()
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
    assert!(
        imported
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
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
    let imports = &snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .names
        .imports;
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
