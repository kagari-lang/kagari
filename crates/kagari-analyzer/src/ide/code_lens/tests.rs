use crate::{
    ide::{
        code_lens::{Relation, locations, sites},
        references::WorkspaceQueries,
    },
    lexical_index::LexicalIndex,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::sync::Arc;

const ROOT: &str = include_str!("../../../tests/fixtures/lsp/presentation-lenses.kgr");
const DOWNSTREAM: &str = include_str!("../../../tests/fixtures/lsp/presentation-downstream.kgr");

#[test]
fn code_lens_counts_use_exact_workspace_sites_with_or_without_index() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let owner = ModuleIdentity::root("lenses");
    let root = sources
        .set("/lenses/root.kgr", ROOT.into(), SourceLayer::Overlay)
        .unwrap();
    let downstream = sources
        .set(
            "/lenses/downstream.kgr",
            DOWNSTREAM.into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    sources
        .bind_module("/lenses/root.kgr", owner.clone())
        .unwrap();
    sources
        .bind_module("/lenses/downstream.kgr", owner.child("downstream").unwrap())
        .unwrap();
    let physical = sources.snapshot();
    let input = physical.file(root).unwrap();
    let child = physical.file(downstream).unwrap();
    let view = SemanticDb::default()
        .snapshot(
            include_foundation(physical.clone(), &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    let views = [Arc::new(view)];
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let lenses = sites(input, true, true, &cancel).unwrap();
    let find = |name: &str, relation| {
        lenses
            .iter()
            .find(|site| {
                site.relation == relation && ROOT.get(site.span.start..site.span.end) == Some(name)
            })
            .copied()
            .unwrap()
    };

    let measure = find("measure", Relation::References);
    let refs = locations(
        &WorkspaceQueries::new(&views, &views, &physical, None),
        root,
        measure,
        &cancel,
    )
    .unwrap();
    let indexed = WorkspaceQueries::new(&views, &views, &physical, Some(&index));
    assert_eq!(locations(&indexed, root, measure, &cancel).unwrap(), refs);
    let at = ROOT.rfind("measure()").unwrap();
    let mut expected = vec![input.span(Span::new(at, at + "measure".len())).unwrap()];
    expected.extend(
        DOWNSTREAM
            .match_indices("measure")
            .map(|(start, name)| child.span(Span::new(start, start + name.len())).unwrap()),
    );
    assert_eq!(refs.len(), expected.len());
    assert!(refs.iter().all(|site| expected.contains(site)));

    let implementation = find("CountValue", Relation::Implementations);
    let targets = locations(&indexed, root, implementation, &cancel).unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].file, downstream);
    assert_eq!(
        targets[0].range.start,
        DOWNSTREAM.find("impl CountValue").unwrap()
    );
}
