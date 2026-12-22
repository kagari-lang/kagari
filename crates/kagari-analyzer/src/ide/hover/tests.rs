use super::hover_at;
use crate::{
    AnalyzerQueries,
    query_tests::{fixture_module, set_fixture, with_foundation},
};
use kagari_base::span::Span;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/hover-docs.kgr");

#[test]
fn derived_methods_follow_the_request_across_revisions_and_keep_the_supplier_distinct() {
    const MODEL: &str = include_str!("../../../tests/fixtures/lsp/derive-model.kgr");
    const CLIENT: &str = include_str!("../../../tests/fixtures/lsp/derive-client.kgr");
    let mut sources = SourceDatabase::default();
    let model = set_fixture(
        &mut sources,
        "mem://model",
        fixture_module("pkg", &["model"]),
        MODEL,
    );
    let client = set_fixture(
        &mut sources,
        "mem://client",
        fixture_module("pkg", &[]),
        CLIENT,
    );
    let mut db = SemanticDb::default();
    let cancel = Default::default();
    let before = db
        .snapshot(with_foundation(sources.snapshot()), &cancel)
        .unwrap();
    let edited = MODEL.replace("Debug, Hash", "Hash, Debug");
    sources
        .set("mem://model", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let after = db
        .snapshot(with_foundation(sources.snapshot()), &cancel)
        .unwrap();
    let call = CLIENT.find("hash()").unwrap();
    for (view, text) in [(&before, MODEL), (&after, edited.as_str())] {
        let checked = view.module(client).unwrap().analyze(&cancel).unwrap();
        assert!(
            checked.diagnostics().is_empty(),
            "{:?}",
            checked.diagnostics()
        );
        let queries = view.queries();
        let start = text.find("Hash").unwrap();
        let site = view
            .source(model)
            .unwrap()
            .span(Span::new(start, start + 4))
            .unwrap();
        let target = queries
            .definition_at(client, call, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(target.origin, site);
        let docs = queries
            .documentation_at(client, call, &cancel)
            .unwrap()
            .unwrap();
        assert!(
            docs.documentation
                .contains("Returns this value's hash code")
        );
        assert_eq!(docs.declaration.name, "hash");
        let fallback = queries
            .definition_location(client, CLIENT.find("debug()").unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(
            view.source(fallback.file).unwrap().name(),
            "kagari-core:///core/fmt.kgr"
        );
        let supplier = queries
            .definition_location(model, start, &cancel)
            .unwrap()
            .unwrap();
        let core = view.source(supplier.file).unwrap();
        assert_eq!(core.name(), "kagari-core:///core/hash.kgr");
        assert_eq!(
            &core.text()[supplier.range.start..supplier.range.end],
            "Hash"
        );
        for (file, offset) in [
            (model, start),
            (client, call),
            (client, CLIENT.find("Key<").unwrap()),
        ] {
            let info = hover_at(view, file, offset, &cancel).unwrap().unwrap();
            assert!(
                info.markdown
                    .contains("impl<T, Phantom> Hash for Key<T, Phantom> where T: Hash"),
                "{info:?}"
            );
            assert!(!info.markdown.contains("secret"));
            assert_eq!(
                info.declaration,
                queries.definition_location(file, offset, &cancel).unwrap()
            );
        }
        let methods = queries
            .completion(client, call + 1, None, &cancel)
            .unwrap()
            .unwrap();
        let hash = methods
            .candidates
            .iter()
            .find(|c| c.label == "hash")
            .unwrap();
        assert_eq!(hash.declaration.as_ref(), Some(&target.id));
        assert_eq!(hash.origin, Some(site));
        let attributes = queries
            .completion(model, start + 1, None, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(
            attributes
                .candidates
                .iter()
                .map(|c| c.label.as_str())
                .collect::<Vec<_>>(),
            ["Eq", "Hash", "PartialEq"]
        );
    }
}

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

    let ty = SOURCE.rfind("Entry").unwrap();
    let result = hover_at(&view, file, ty, &cancel).unwrap().unwrap();
    assert!(
        result
            .markdown
            .starts_with("```kgr\nvalue struct Entry\n```")
    );
    let definition = view
        .queries()
        .definition_location(file, ty, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(result.declaration, Some(definition));
    assert_eq!(definition.range.start, SOURCE.find("Entry").unwrap());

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
