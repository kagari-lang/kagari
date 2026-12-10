use super::CompletionKind;
use crate::{AnalyzerQueries, query_tests::with_foundation};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};

const ITEMS: &str = include_str!("../../../tests/fixtures/lsp/completion-items.kgr");
const SCOPE: &str = include_str!("../../../tests/fixtures/lsp/completion-scope.kgr");

#[test]
fn incomplete_nested_receiver_offers_accessible_fields_and_trait_methods() {
    let (file, view) = analyze(ITEMS);
    let queries = view.queries();
    let cursor = ITEMS.find("container.items.").unwrap() + "container.items.".len();
    let list = queries
        .completion(file, cursor, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(list.replacement, Span::new(cursor, cursor));
    assert_eq!(
        list.candidates
            .iter()
            .map(|candidate| (candidate.label.as_str(), candidate.kind))
            .collect::<Vec<_>>(),
        [
            ("length", CompletionKind::Field),
            ("measure", CompletionKind::Method)
        ]
    );
    for candidate in &list.candidates {
        let origin = candidate.origin.unwrap();
        assert_eq!(origin.file, file);
        assert_eq!(
            &ITEMS[origin.range.start..origin.range.end],
            candidate.label
        );
    }
}

#[test]
fn lexical_completion_uses_shadowing_prefix_and_cursor_context() {
    let (file, view) = analyze(SCOPE);
    let queries = view.queries();
    let start = SCOPE.find("candidate;").unwrap();
    let list = queries
        .completion(file, start, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        list.candidates
            .iter()
            .any(|it| it.label == "argument" && it.kind == CompletionKind::Binding)
    );
    assert!(
        list.candidates
            .iter()
            .any(|it| it.label == "val" && it.kind == CompletionKind::Keyword)
    );
    assert!(!list.candidates.iter().any(|it| it.label == "later"));

    let list = queries
        .completion(file, start + 4, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(
        list.replacement,
        Span::new(start, start + "candidate".len())
    );
    let [candidate] = list.candidates.as_slice() else {
        panic!("{list:?}")
    };
    assert_eq!(candidate.label, "candidate");
    assert_eq!(
        candidate.origin.unwrap().range.start,
        SCOPE.find("candidate = 1").unwrap()
    );

    let cursor = SCOPE.find("// candidate.").unwrap() + "// candidate.".len();
    assert!(
        queries
            .completion(file, cursor, &Default::default())
            .unwrap()
            .is_none()
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        queries.completion(file, cursor, &cancel),
        Err(AnalysisError::Cancelled)
    );
}

fn analyze(text: &str) -> (FileId, ProjectView) {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("completion.kgr", text.into(), SourceLayer::Overlay)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    (file, view)
}
