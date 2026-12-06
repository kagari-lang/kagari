use crate::{
    imports::{ModuleGraph, ModuleOrderError},
    lower::lower_module,
    tests::{import_test_identity as identity, insert_import_test_source as insert},
};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source_database::SourceDatabase;

mod provenance;
mod solver;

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
