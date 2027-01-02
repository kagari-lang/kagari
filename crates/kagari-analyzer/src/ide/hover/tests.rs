use super::hover_at;
use crate::{
    AnalyzerQueries,
    ide::{
        inlay_hints::{HintKinds, hints},
        signature::signature_help_at,
    },
    query_tests::{fixture_module, set_fixture, with_foundation, with_standard_sources},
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
        let debug_start = text.find("Debug").unwrap();
        let debug_site = view
            .source(model)
            .unwrap()
            .span(Span::new(debug_start, debug_start + 5))
            .unwrap();
        let derived_debug = queries
            .definition_at(client, CLIENT.find("debug()").unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(derived_debug.origin, debug_site);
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
            .completion(client, call + 1, None, Default::default(), &cancel)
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
            .completion(model, start + 1, None, Default::default(), &cancel)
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
            "crate::helpers\npub fn keep(value: i32) -> i32",
            "Return the supplied value unchanged.",
        ),
        (
            "count",
            "count))",
            "crate\nval count: i32",
            "The stored count.",
        ),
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
    let declared = hover_at(&view, file, SOURCE.find("keep<T>").unwrap(), &cancel)
        .unwrap()
        .unwrap();
    assert!(declared.markdown.contains("pub fn keep<T>(value: T) -> T"));
    assert!(
        declared
            .markdown
            .ends_with("Return the supplied value unchanged.")
    );
    let field = SOURCE.find("count))").unwrap();
    assert!(hover_at(&view, file, field - 1, &cancel).unwrap().is_none());

    let ty = SOURCE.rfind("Entry").unwrap();
    let result = hover_at(&view, file, ty, &cancel).unwrap().unwrap();
    assert!(
        result
            .markdown
            .starts_with("```kgr\ncrate\nvalue struct Entry {\n    val count: i32,\n}\n```")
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
        result.markdown.contains("mod crate::helpers")
            && result.markdown.ends_with("Helpers for the editor.")
    );
    assert!(result.declaration.is_some());
    assert!(view.module(file).unwrap().checked_analysis().is_none());
}

#[test]
fn partial_map_presentation_tracks_later_constraints_and_their_removal() {
    const MAP: &str = include_str!("../../../tests/fixtures/lsp/presentation-partial-map.kgr");
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let cancel = Default::default();
    let kinds = HintKinds {
        annotation_edits: true,
        binding_types: true,
        closure_parameter_types: false,
        chained_types: false,
        parameter_names: false,
    };
    let key_only = MAP.replace("    m.insert(1, true);\n", "");
    let empty = key_only.replace("    m.get(1);\n", "");
    for (source, local, template) in [
        (empty.as_str(), "HashMap<_, _>", "HashMap<K, V>"),
        (key_only.as_str(), "HashMap<i32, _>", "HashMap<i32, V>"),
        (MAP, "HashMap<i32, bool>", "HashMap<i32, bool>"),
        (empty.as_str(), "HashMap<_, _>", "HashMap<K, V>"),
    ] {
        let file = sources
            .set("map.kgr", source.into(), SourceLayer::Overlay)
            .unwrap();
        let physical = sources.snapshot();
        let input = physical.file(file).unwrap();
        let view = db
            .snapshot(with_standard_sources(physical.clone()), &cancel)
            .unwrap();
        let start = source.find("m =").unwrap();
        for offset in [start, source.rfind("m;").unwrap()] {
            let hover = hover_at(&view, file, offset, &cancel).unwrap().unwrap();
            assert_eq!(hover.markdown, format!("```kgr\nm: {local}\n```"));
        }
        let hints = hints(&view, input, Span::new(start, start + 2), kinds, &cancel).unwrap();
        let [hint] = hints.as_slice() else {
            panic!("expected map hint: {hints:?}")
        };
        assert_eq!(hint.label, local);
        if local.contains('_') {
            assert!(hint.annotation.is_none());
        }
        let cursor = source.find("new(").unwrap() + "new(".len();
        let signature = signature_help_at(&view, file, cursor, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(signature.label, format!("fn new() -> {template}"));
        if source == key_only {
            let constructor = hover_at(&view, file, source.find("new()").unwrap(), &cancel)
                .unwrap()
                .unwrap();
            assert!(
                constructor.markdown.contains("fn new() -> HashMap<i32, V>"),
                "{constructor:?}"
            );
        }
    }
}

#[test]
fn partial_call_hover_distinguishes_the_template_from_caller_bindings() {
    const PAIRS: &str = include_str!("../../../tests/fixtures/lsp/presentation-partial-pairs.kgr");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("pairs.kgr", PAIRS.into(), SourceLayer::Base)
        .unwrap();
    let cancel = Default::default();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &cancel)
        .unwrap();
    let at = |anchor: &str| {
        hover_at(&view, file, PAIRS.find(anchor).unwrap(), &cancel)
            .unwrap()
            .unwrap()
            .markdown
    };
    for (anchor, label) in [
        ("concrete =", "concrete: (i32, _)"),
        ("generic =", "generic: (T, _)"),
        ("hidden =", "hidden: (_, _)"),
        ("unknown =", "unknown"),
    ] {
        assert_eq!(at(anchor), format!("```kgr\n{label}\n```"));
    }
    assert!(at("pair()").contains("fn pair<A, B>(a: A, b: B) -> (A, B)"));
    assert!(at("pair(1)").contains("fn pair(a: i32, b: B) -> (i32, B)"));
    assert!(at("pair(model").contains("fn pair(a: _, b: B) -> (_, B)"));
    let wrap = at("wrap()");
    assert!(!wrap.contains("Secret"), "{wrap}");
    assert!(wrap.contains("pub fn wrap(x: T) -> (_, T)"), "{wrap}");
    assert!(at("pair(item)").contains("fn pair(a: B, b: _) -> (B, _)"));
}

#[test]
fn checked_calls_operators_and_constants_use_the_selected_body() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/hover-operations.kgr");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("operations.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let cancel = Default::default();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &cancel)
        .unwrap();
    let module = view.module(file).unwrap();
    let at = |anchor: &str| hover_at(&view, file, SOURCE.rfind(anchor).unwrap(), &cancel).unwrap();
    assert!(!at("LIMIT:").unwrap().markdown.contains(" = "));
    let record = at("Record,").unwrap();
    assert!(record.markdown.contains("pub val age: i32"), "{record:?}");
    assert!(!record.markdown.contains("secret"));
    let annotation = SOURCE.find("start: Number").unwrap() + "start: ".len();
    let definition = view
        .queries()
        .definition_location(file, annotation, &cancel)
        .unwrap()
        .unwrap();
    let number = SOURCE.find("Number").unwrap();
    assert_eq!(definition.file, file);
    assert_eq!(definition.range, Span::new(number, number + "Number".len()));
    let endpoint = at("1u8").unwrap();
    assert_eq!(endpoint.markdown, "```kgr\nu8\n```");
    assert_eq!(endpoint.declaration, None);
    let method = at("pick(n)").unwrap();
    assert!(
        method
            .markdown
            .contains("impl<T> Reader<T>\npub(crate) fn pick(fallback: i32) -> i32"),
        "{method:?}"
    );
    assert!(method.markdown.ends_with("Return the fallback."));
    let explicit = at("add(r.age").unwrap();
    assert!(
        explicit.markdown.contains("trait Add")
            && explicit.markdown.contains("fn add(rhs: i32) -> i32"),
        "{explicit:?}"
    );
    let overloaded = at("+ INITIAL").unwrap();
    assert_eq!(overloaded.declaration, explicit.declaration);
    assert!(
        overloaded.markdown.contains("<Number as Add<i32")
            && overloaded.markdown.contains("::add(i32) -> i32"),
        "{overloaded:?}"
    );
    for (anchor, expected) in [
        ("INITIAL;", "const SCORE: i32 = 42"),
        ("LIMIT +", "const LIMIT: i32 = 3"),
        ("await?", "Task<Option<i32>>.await -> Option<i32>"),
        ("Some(pending", "fn Some(bool) -> Option<bool>"),
    ] {
        let hover = at(anchor).unwrap_or_else(|| panic!("no hover on {anchor}"));
        assert!(hover.markdown.contains(expected), "{hover:?}");
    }
    assert!(!at("BASE\n").unwrap().markdown.contains(" = "));
    let propagate = at("? >").unwrap();
    let question = SOURCE.find('?').unwrap();
    assert_eq!(propagate.range, Span::new(question, question + 1));
    for part in ["Option<i32>? -> i32", "`Some`", "`None`", "`Option<bool>`"] {
        assert!(propagate.markdown.contains(part), "{propagate:?}");
    }
    assert!(at(">>").is_none());
    assert!(module.checked_analysis().is_none());
    let checked = module.analyze(&cancel).unwrap();
    assert!(
        checked.diagnostics().is_empty(),
        "{:?}",
        checked.diagnostics()
    );
    assert!(at("LIMIT:").unwrap().markdown.contains(" = 3"));
}

#[test]
fn aggregate_previews_stop_before_a_large_payload_or_long_variant_list() {
    let payload = "i32, ".repeat(128);
    let variants = (0..24).map(|n| format!("V{n}, ")).collect::<String>();
    let text = format!("enum Large {{ Head, Huge({payload}bool) }} enum Many {{ {variants}Last }}");
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("preview.kgr", text.clone(), SourceLayer::Base)
        .unwrap();
    let cancel = Default::default();
    let view = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    for (name, visible, omitted) in [("Large", "Head", "Huge"), ("Many", "V0", "Last")] {
        let hover = hover_at(&view, file, text.find(name).unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert!(
            hover.markdown.contains(visible) && hover.markdown.contains('…'),
            "{hover:?}"
        );
        assert!(!hover.markdown.contains(omitted), "{hover:?}");
    }
    assert!(view.module(file).unwrap().checked_analysis().is_none());
}

#[test]
fn recovery_does_not_assign_an_enclosing_type_to_invalid_operators() {
    for (source, token, code) in [
        (
            "fn f(t: core::task::Task<i32>) -> i32 { t.await }",
            "await",
            "E0302",
        ),
        ("fn f(i: i32) -> i32 { i? }", "?", "E0225"),
    ] {
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("recovery.kgr", source.into(), SourceLayer::Base)
            .unwrap();
        let cancel = Default::default();
        let view = SemanticDb::default()
            .snapshot(with_standard_sources(sources.snapshot()), &cancel)
            .unwrap();
        assert!(
            hover_at(&view, file, source.find(token).unwrap(), &cancel)
                .unwrap()
                .is_none()
        );
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        assert!(
            diagnostics.iter().any(|d| d.kind.code() == code),
            "{source}: {diagnostics:?}"
        );
    }
}
