use crate::ide::inlay_hints::{HintKinds, hints};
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
        (after("val chained = make()"), "Sample"),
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
        assert_eq!(hint.location, location);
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

fn after(text: &str) -> usize {
    INPUT.find(text).unwrap() + text.len()
}
