use crate::ide::inlay_hints::{HintKind, HintKinds, hints};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const INPUT: &str = include_str!("../../../tests/fixtures/lsp/presentation-hints.kgr");

#[test]
fn only_visible_inferred_binding_closure_and_chain_sites_get_type_hints() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("/viewport/hints.kgr", INPUT.into(), SourceLayer::Overlay)
        .unwrap();
    let physical = sources.snapshot();
    let input = physical.file(id).unwrap();
    let project = include_foundation(physical.clone(), &cancel).unwrap();
    let view = SemanticDb::default().snapshot(project, &cancel).unwrap();
    let types = HintKinds {
        parameter_names: false,
        annotation_edits: false,
        binding_types: true,
        closure_parameter_types: true,
        chained_types: true,
    };
    let start = INPUT.find("val annotated").unwrap();
    let end = INPUT.find("annotated.inner +").unwrap();
    let result = hints(&view, input, Span::new(start, end), types, &cancel).unwrap();
    let expected = [
        (after("val local"), "Sample"),
        (after("val output"), "i32"),
        (after("apply('😀', |value"), "Sample"),
        (after("val chained"), "i32"),
        (after("val chained =\n        make()"), "Sample"),
        (after(".wrap()"), "Sample"),
    ];
    assert_eq!(
        result
            .iter()
            .map(|hint| (hint.offset, hint.label.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    let declaration = INPUT.find("Sample").unwrap();
    let location = input.span(Span::new(declaration, declaration + "Sample".len()));
    for hint in result.iter().filter(|hint| hint.label == "Sample") {
        let [link] = hint.links.as_slice() else {
            panic!("expected one Sample link")
        };
        assert_eq!(Some(link.location), location);
        assert_eq!(link.range, Span::new(0, "Sample".len()));
    }

    let clipped = hints(
        &view,
        input,
        Span::new(after("val output"), after("apply('😀', |value")),
        types,
        &cancel,
    )
    .unwrap();
    assert_eq!(clipped.len(), 1);
    assert_eq!(clipped[0].offset, after("val output"));
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn partial_binding_hints_link_only_known_visible_components_without_edits() {
    const PAIRS: &str = include_str!("../../../tests/fixtures/lsp/presentation-partial-pairs.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("pairs.kgr", PAIRS.into(), SourceLayer::Base)
        .unwrap();
    let physical = sources.snapshot();
    let input = physical.file(file).unwrap();
    let view = SemanticDb::default()
        .snapshot(
            include_foundation(physical.clone(), &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    let kinds = HintKinds {
        annotation_edits: true,
        binding_types: true,
        closure_parameter_types: false,
        chained_types: false,
        parameter_names: false,
    };
    let hints = hints(&view, input, Span::new(0, PAIRS.len()), kinds, &cancel).unwrap();
    assert_eq!(
        hints
            .iter()
            .map(|hint| hint.label.as_str())
            .collect::<Vec<_>>(),
        ["(i32, _)", "(T, _)", "(_, _)"]
    );
    assert!(hints.iter().all(|hint| hint.annotation.is_none()));
    assert!(hints[2].links.is_empty());
    let [link] = hints[1].links.as_slice() else {
        panic!("only the caller's T should be linked")
    };
    assert_eq!(link.range, Span::new(1, 2));
    let caller = PAIRS.find("edit<T>").unwrap() + "edit<".len();
    assert_eq!(link.location.range.start, caller);
}

#[test]
fn argument_labels_follow_checked_calls_without_shifting_across_missing_arguments() {
    const CALLS: &str = include_str!("../../../tests/fixtures/lsp/presentation-arguments.kgr");
    let options = HintKinds {
        parameter_names: true,
        annotation_edits: false,
        binding_types: false,
        closure_parameter_types: false,
        chained_types: false,
    };
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    for malformed in [false, true] {
        let text = if malformed {
            CALLS
                .replace("pick((7), 9)", "pick(, (7), 9)")
                .replace("_tag: char", ": char")
        } else {
            CALLS.to_owned()
        };
        let id = sources
            .set("/viewport/calls.kgr", text.clone(), SourceLayer::Overlay)
            .unwrap();
        let physical = sources.snapshot();
        let input = physical.file(id).unwrap();
        let view = db
            .snapshot(
                include_foundation(physical.clone(), &cancel).unwrap(),
                &cancel,
            )
            .unwrap();
        let labels = |start, end| {
            hints(&view, input, Span::new(start, end), options, &cancel)
                .unwrap()
                .into_iter()
                .map(|hint| {
                    assert_eq!(hint.kind, HintKind::Parameter);
                    (hint.offset, hint.label)
                })
                .collect::<Vec<_>>()
        };
        let at = |marker: &str| text.find(marker).unwrap();
        let nested = labels(at("(7), 9"), at("9)"));
        if malformed {
            assert!(nested.is_empty(), "{nested:?}");
            assert_eq!(
                labels(at("'😀', 22"), at("22)") + 1),
                [(at("22"), "amount".into())]
            );
            continue;
        }
        assert_eq!(nested, [(at("(7), 9"), "first".into())]);
        assert!(labels(at("7), 9"), at("9)")).is_empty());
        let expected = [
            ("-2", "left"),
            ("pick((7", "right"),
            ("(7), 9", "first"),
            ("9)", "second"),
            ("right, window", "first"),
            ("window.left);", "second"),
            ("22", "amount"),
            ("77", "width"),
        ]
        .map(|(marker, name)| (at(marker), name.to_owned()));
        assert_eq!(labels(0, text.len()), expected);
        assert!(view.diagnostics(id, &cancel).unwrap().is_empty());
        assert_eq!(labels(0, text.len()), expected);
    }
}

fn after(text: &str) -> usize {
    INPUT.find(text).unwrap() + text.len()
}
