use super::hover_at;
use crate::AnalyzerQueries;
use kagari_base::span::Span;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/hover-docs.kgr");

#[test]
fn hover_uses_exact_reference_spans_and_authored_docs() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("hover.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let cancel = Default::default();
    for (name, use_site, code, docs) in [
        (
            "keep",
            "keep(entry",
            "pub fn keep<T>(value: T) -> T",
            "Return the supplied value unchanged.",
        ),
        ("count", "count))", "val count: i32", "The stored count."),
    ] {
        let use_start = SOURCE.find(use_site).unwrap();
        let result = hover_at(&view, file, use_start + 1, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(result.range, Span::new(use_start, use_start + name.len()));
        assert_ne!(result.declaration.unwrap().range, result.range);
        assert!(
            result.markdown.starts_with(&format!("```kgr\n{code}\n```")),
            "{}",
            result.markdown
        );
        assert!(result.markdown.ends_with(docs));
    }
    let field = SOURCE.find("count))").unwrap();
    assert!(hover_at(&view, file, field - 1, &cancel).unwrap().is_none());

    let entry = SOURCE.find("entry: Entry").unwrap();
    let result = hover_at(&view, file, entry, &cancel).unwrap().unwrap();
    assert_eq!(result.range, Span::new(entry, entry + "entry".len()));
    assert_eq!(result.markdown, "```kgr\nentry: Entry\n```");
    assert_eq!(
        view.queries()
            .definition_location(file, entry, &cancel)
            .unwrap(),
        result.declaration,
    );

    let module = SOURCE.find("helpers::keep").unwrap();
    let result = hover_at(&view, file, module, &cancel).unwrap().unwrap();
    assert_eq!(result.range, Span::new(module, module + "helpers".len()));
    assert!(
        result.markdown.contains("mod ") && result.markdown.ends_with("Helpers for the editor.")
    );
    assert!(result.declaration.is_some());
    assert!(view.module(file).unwrap().checked_analysis().is_none());
}
