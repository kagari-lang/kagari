use crate::db::SemanticDb;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_core_source::packaged_modules;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::language::binding;

#[test]
fn only_constructing_a_future_adds_its_canonical_owner() {
    let cases = [
        ("function", "async fn work() -> i32 { 1 }", true),
        ("block", "fn work() { val pending = async { 1 }; }", true),
        (
            "closure",
            "fn work() { val pending = async |x: i32| x; }",
            true,
        ),
        (
            "plain",
            "fn work() { val text = |x: i32| \"async\"; }",
            false,
        ),
    ];
    let path = |name| format!("{name}.kgr");
    let identity = |name| ModuleIdentity::single_file(path(name));
    let documents = cases
        .iter()
        .map(|&(name, text, _)| CapturedSource {
            key: path(name),
            display_name: path(name),
            module: identity(name),
            text: text.into(),
        })
        .collect();
    let cancel = CancellationToken::default();
    let source = SourceDatabase::default()
        .replace_captured(documents, Default::default(), &cancel)
        .unwrap();
    let future = binding::future_declaration();
    let owner = future.module();
    let future_source = packaged_modules()
        .iter()
        .find(|file| file.module_identity() == owner)
        .unwrap();
    let mut db = SemanticDb::default();
    // The syntax role works with just its owner, without any package alias.
    let complete = source
        .clone()
        .include_files([future_source.clone()], &cancel)
        .unwrap();
    let snapshot = db.snapshot(complete, &cancel).unwrap();
    // A previous query's interned identity cannot supply an omitted declaration.
    let without_owner = db.snapshot(source, &cancel).unwrap();
    let graph = snapshot.module_graph();
    let future = binding::future_declaration().module().clone();
    for (name, _, constructs_future) in cases {
        let node = graph.node(&identity(name)).unwrap();
        let expected = if constructs_future {
            std::slice::from_ref(&future)
        } else {
            &[]
        };
        assert_eq!(node.dependencies(), expected, "{name}");
        snapshot.check_program(node.file, &cancel).unwrap();
        let diagnostics = without_owner
            .module(node.file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics();
        if constructs_future {
            assert!(
                matches!(diagnostics, [diagnostic] if matches!(diagnostic.kind, DiagnosticKind::UnsupportedSyntax { feature: "async requires core::future::Future" })),
                "{name}: {diagnostics:?}"
            );
        } else {
            assert!(diagnostics.is_empty(), "{name}: {diagnostics:?}");
        }
    }
}
