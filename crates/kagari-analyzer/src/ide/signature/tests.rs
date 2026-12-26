use super::{SignatureInfo, signature_help_at};
use crate::query_tests::with_foundation;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/signature-calls.kgr");
const VALUES: &str = include_str!("../../../tests/fixtures/lsp/signature-values.kgr");

fn signatures(source: &str) -> impl Fn(usize) -> Option<SignatureInfo> {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("signature.kgr", source.into(), SourceLayer::Base)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    move |cursor| {
        let result = signature_help_at(&view, file, cursor, &CancellationToken::default()).unwrap();
        assert!(view.module(file).unwrap().checked_analysis().is_none());
        result
    }
}

#[test]
fn open_generic_call_uses_the_declared_contract_without_inferred_arguments() {
    let cursor = SOURCE.find("generic(1)").unwrap() + "generic(".len();
    let signature = signatures(&SOURCE[..cursor])(cursor).unwrap();
    assert_eq!(signature.active_parameter, 0);
    assert_eq!(signature.label, "fn generic(value: T) -> T");
    let parameter = signature.parameters[0].label;
    assert_eq!(&signature.label[parameter.start..parameter.end], "value: T");
    assert_eq!(
        signatures(SOURCE)(cursor).unwrap().label,
        "fn generic(value: i32) -> i32"
    );
}

#[test]
fn partial_calls_keep_checked_components_and_fill_only_template_holes() {
    const PAIRS: &str = include_str!("../../../tests/fixtures/lsp/presentation-partial-pairs.kgr");
    let source = PAIRS
        .replace("pair(1)", "pair(1, )")
        .replace("project(1)", "project(1, )");
    let at = signatures(&source);
    let call = |anchor: &str| at(source.find(anchor).unwrap() + anchor.len()).unwrap();
    let pair = call("pair(1, ");
    assert_eq!(pair.active_parameter, 1);
    assert_eq!(pair.label, "fn pair(a: i32, b: B) -> (i32, B)");
    assert_eq!(call("pair(value").label, "fn pair(a: T, b: B) -> (T, B)");
    assert_eq!(call("pair(item").label, "fn pair(a: B, b: _) -> (B, _)");
    assert_eq!(
        call("pair(model::make()").label,
        "fn pair(a: _, b: B) -> (_, B)"
    );
    let project = call("project(1, ");
    let range = project.parameters[project.active_parameter].label;
    assert_eq!(&project.label[range.start..range.end], "rest: (i32, B)");
}

#[test]
fn nested_commas_and_trailing_trivia_select_the_outer_argument_slot() {
    let call = SOURCE.find("outer(inner(a, b), true)").unwrap();
    let outer_slot = call + "outer(inner(a, b), ".len();
    let unfinished = format!("mod child {{\n{}\n\n    ", &SOURCE[..outer_slot]);
    let signature = signatures(&unfinished)(unfinished.len()).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(
        signature.label,
        "fn outer(first: (i32, i32), flag: bool) -> (i32, i32)"
    );
    assert_eq!(
        signature.documentation.as_deref(),
        Some("Select the first pair.")
    );
    let labels = signature
        .parameters
        .iter()
        .map(|parameter| &signature.label[parameter.label.start..parameter.label.end])
        .collect::<Vec<_>>();
    assert_eq!(labels, ["first: (i32, i32)", "flag: bool"]);

    let missing = SOURCE.replacen("inner(a, b), true", "inner(a, b) true", 1);
    assert_eq!(
        signatures(&missing)(outer_slot - 1)
            .unwrap()
            .active_parameter,
        1
    );

    let inner_slot = call + "outer(inner(a, ".len();
    let complete = signatures(SOURCE);
    let signature = complete(inner_slot).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(signature.label, "fn inner(a: i32, b: i32) -> (i32, i32)");
    let after_call = call + "outer(inner(a, b), true)".len();
    assert!(complete(after_call).is_none());

    // Keep the outer target valid: an unresolved inner callee must not pick it.
    let unresolved = SOURCE.replacen("outer(inner(a, b)", "outer(other(a, b)", 1);
    assert!(signatures(&unresolved)(inner_slot).is_none());
}

#[test]
fn a_diverging_argument_keeps_the_named_declaration_visible() {
    let source = SOURCE.replace("generic(1)", "inner(loop {}, 1)");
    let cursor = source.find("inner(loop {}, ").unwrap() + "inner(loop {}, ".len();
    let signature = signatures(&source)(cursor).unwrap();
    assert_eq!(signature.active_parameter, 1);
    assert_eq!(signature.label, "fn inner(a: i32, b: i32) -> (i32, i32)");
}

#[test]
fn trait_method_slots_omit_the_checked_receiver() {
    let source = include_str!("../../../tests/fixtures/native-signature-help.kgr");
    let cursor = source.find("verify(1)").unwrap() + "verify(".len();
    let signature = signatures(source)(cursor).unwrap();
    assert_eq!(signature.label, "fn verify(flag: bool) -> i32");
    assert_eq!(signature.parameters.len(), 1);
    assert_eq!(signature.active_parameter, 0);
}

#[test]
fn tuple_constructors_use_applied_payloads_and_keep_the_template_on_inference_failure() {
    let complete = signatures(VALUES);
    let after = |anchor: &str| VALUES.find(anchor).unwrap() + anchor.len();
    let some = after("= Some(");
    let open = signatures(&VALUES[..some])(some).unwrap();
    assert_eq!(open.label, "fn Some(T) -> Option<T>");
    assert_eq!(
        open.documentation.as_deref(),
        Some("Contains one value of type `T`.")
    );
    assert_eq!(
        complete(some + 1).unwrap().label,
        "fn Some(i32) -> Option<i32>"
    );
    assert_eq!(
        complete(after("= Ok(")).unwrap().label,
        "fn Ok(i32) -> Result<i32, bool>"
    );
    assert_eq!(
        complete(after("= Err(")).unwrap().label,
        "fn Err(bool) -> Result<i32, bool>"
    );
    let partial = VALUES.replace("_ok: Result<i32, bool>", "_ok");
    let cursor = partial.find("Ok(7)").unwrap() + "Ok(".len();
    assert_eq!(
        signatures(&partial)(cursor).unwrap().label,
        "fn Ok(i32) -> Result<i32, E>"
    );
    let outer = complete(after("Event::Pair(12, Some(true)")).unwrap();
    assert_eq!(outer.active_parameter, 1);
    assert_eq!(
        outer.label,
        "fn Pair(i32, Option<bool>) -> Event<i32, bool>"
    );
    let parameter = outer.parameters[1].label;
    assert_eq!(&outer.label[parameter.start..parameter.end], "Option<bool>");
}

#[test]
fn unit_and_named_variants_do_not_offer_positional_parameters() {
    for invalid in ["Event::Empty()", "Event::Named(12)"] {
        let source = VALUES.replace("Event::Pair(12, Some(true))", invalid);
        let cursor = source.find(invalid).unwrap() + invalid.find('(').unwrap() + 1;
        assert!(signatures(&source)(cursor).is_none(), "{invalid}");
    }
}

#[test]
fn function_values_and_callable_bounds_keep_each_explicit_argument() {
    let complete = signatures(VALUES);
    let inner = VALUES.find("f(1, true)").unwrap() + "f(1, ".len();
    let bound = complete(inner).unwrap();
    assert_eq!(bound.label, "fn(i32, bool) -> i32");
    assert_eq!(bound.active_parameter, 1);
    let value = complete(inner + "true), ".len()).unwrap();
    assert_eq!(value.label, "fn callback(i32, bool) -> i32");
    assert_eq!(value.active_parameter, 1);
}
