use super::at;
use crate::{
    AnalyzerQueries,
    file::SelectedBody,
    ide::{
        imports::SourceEdit,
        inlay_hints::{HintKinds, hints},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::{
    db::{ProjectView, SemanticDb},
    typeck::table::CallTarget,
};
use kagari_source::{
    diagnostic::Severity,
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};

const EDITS: HintKinds = HintKinds {
    annotation_edits: true,
    parameter_names: false,
    binding_types: true,
    closure_parameter_types: false,
    chained_types: false,
};

const INPUT: &str = include_str!("../../../tests/fixtures/lsp/annotation-locals.kgr");

#[test]
fn a_same_named_trait_must_not_change_dispatch() {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(INPUT, &cancel);
    let source = view.source(id).unwrap();
    let name = span(INPUT, "concrete");
    let add = at(&view, source, name, &cancel).unwrap().unwrap();
    assert_eq!(add.span, Span::new(name.end, name.end));
    assert_eq!(add.text, ": crate::m::Item");
    assert!(
        at(&view, source, span(INPUT, "erased"), &cancel)
            .unwrap()
            .is_none()
    );

    let mut applied = INPUT.to_owned();
    applied.insert_str(name.end, &add.text);
    let (edited, id) = analyze(&applied, &cancel);
    let source = edited.source(id).unwrap();
    let remove = at(&edited, source, span(&applied, "crate::m::Item"), &cancel)
        .unwrap()
        .unwrap();
    assert!(remove.text.is_empty());
    let module = edited.queries().analysis_at(id, name.start).unwrap();
    let selected = SelectedBody::at(module, name.start, &cancel)
        .unwrap()
        .unwrap();
    let file = selected.queries(&cancel);
    let facts = file.facts();
    let target = |call: &str| {
        let site = span(&applied, call);
        let (id, _) = facts
            .lowered
            .module
            .nodes
            .body_expression_sites(file.body_owner().unwrap())
            .find(|(_, span)| *span == site)
            .unwrap();
        facts.typed.type_table().call_resolution(id).unwrap().target
    };
    assert!(matches!(
        target("concrete.value()"),
        CallTarget::SourceFunction(_)
    ));
    assert!(matches!(
        target("erased.value()"),
        CallTarget::TraitMethod { .. }
    ));
    applied.replace_range(remove.span.start..remove.span.end, &remove.text);
    assert_eq!(applied, INPUT);
}

#[test]
fn hints_and_actions_edit_only_whole_context_independent_bindings() {
    let cancel = CancellationToken::default();
    // No whitespace before '=' tests that the type's closing '>' stays a token.
    let input = INPUT.replace("wrapped = wrap", "wrapped=wrap");
    let (view, id) = analyze(&input, &cancel);
    let source = view.source(id).unwrap();
    let patterns = [
        "copied",
        "singleton",
        "wrapped",
        "(grouped)",
        "(left, right)",
        "counter",
    ]
    .map(|name| span(&input, name));
    let viewport = Span::new(patterns[0].start, patterns.last().unwrap().end + 1);
    let visible = hints(&view, source, viewport, EDITS, &cancel).unwrap();
    assert!(visible.iter().any(|hint| hint.label == "(i32,)"));
    let edits = visible
        .into_iter()
        .filter_map(|hint| hint.annotation)
        .collect::<Vec<_>>();
    let expected = [
        Some(": T"),
        Some(": (i32,)"),
        Some(": Slot<i32> "),
        None,
        None,
        Some(": i32"),
    ];
    for (pattern, expected) in patterns.into_iter().zip(expected) {
        let hint = edits
            .iter()
            .find(|edit| pattern.start <= edit.span.start && edit.span.end <= pattern.end);
        assert_eq!(hint.map(|edit| edit.text.as_str()), expected);
        let action = at(&view, source, pattern, &cancel).unwrap();
        assert_eq!(action.as_ref(), hint);
    }
    for name in [
        "target",
        "inferred",
        "empty",
        "annotated",
        "scalar",
        "wrap();",
    ] {
        let selection = span(&input, name);
        assert_eq!(
            at(&view, source, selection, &cancel).unwrap(),
            None,
            "{name}"
        );
    }
    let fixed = at(&view, source, span(&input, "fixed"), &cancel)
        .unwrap()
        .unwrap();
    let annotation = span(&input, "fixed: i64");
    assert_eq!(
        fixed,
        SourceEdit {
            span: Span::new(annotation.start + "fixed".len(), annotation.end),
            text: String::new(),
        }
    );
    let mut all = edits;
    all.push(fixed);
    all.sort_unstable_by_key(|change| change.span.start);
    let mut applied = input;
    for change in all.into_iter().rev() {
        applied.replace_range(change.span.start..change.span.end, &change.text);
    }
    analyze(&applied, &cancel);
}

#[test]
fn inserting_a_type_must_fit_at_the_binding_and_leave_equals_separate() {
    let cancel = CancellationToken::default();
    // Expanding an alias in a nested block can exceed the guarded grammar
    // depth even though this type is valid in its own declaration.
    for (spelling, blocks, expected) in [
        ("[[[i32]]]", 20, None),
        ("[[[i32]]]", 1, Some(": [[[i32]]] ")),
        ("fn() -> !", 0, Some(": fn() -> ! ")),
    ] {
        let input = format!(
            "type Alias={spelling}; fn f(input:Alias){{{}val item=input;{}}}",
            "{".repeat(blocks),
            "}".repeat(blocks)
        );
        let (view, id) = analyze(&input, &cancel);
        let source = view.source(id).unwrap();
        let name = span(&input, "item");
        let [hint] = hints(
            &view,
            source,
            Span::new(name.start, name.end + 1),
            EDITS,
            &cancel,
        )
        .unwrap()
        .try_into()
        .unwrap();
        assert_eq!(
            hint.annotation.as_ref().map(|edit| edit.text.as_str()),
            expected
        );
        assert_eq!(at(&view, source, name, &cancel).unwrap(), hint.annotation);
        if let Some(edit) = hint.annotation {
            let mut applied = input;
            applied.insert_str(edit.span.start, &edit.text);
            analyze(&applied, &cancel);
        }
    }
}

fn span(text: &str, needle: &str) -> Span {
    let start = text.find(needle).unwrap();
    Span::new(start, start + needle.len())
}

fn analyze(text: &str, cancel: &CancellationToken) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("/editor/root.kgr", ModuleIdentity::root("annotations"))
        .unwrap();
    let input = sources
        .set("/editor/root.kgr", text.into(), SourceLayer::Overlay)
        .unwrap();
    let project = include_foundation(sources.snapshot(), cancel).unwrap();
    let view = SemanticDb::default().snapshot(project, cancel).unwrap();
    let diagnostics = view.diagnostics(input, cancel).unwrap();
    assert!(
        diagnostics
            .iter()
            .all(|item| item.severity != Severity::Error),
        "{diagnostics:?}"
    );
    (view, input)
}
