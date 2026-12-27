use crate::{
    AnalyzerQueries,
    ide::completion::{CompletionKind, CompletionList, CompletionRelevance},
    query_tests::with_standard_sources,
};
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{identity::FileId, source::SourceFile, source_database::SourceSnapshot};

const SOURCE: &str = include_str!("../../../../tests/fixtures/lsp/completion-named-fields.kgr");

fn analyze(source: &str) -> (FileId, ProjectView) {
    let file = SourceFile::new("fields.kgr", source);
    let id = file.id();
    let view = SemanticDb::default()
        .snapshot(
            with_standard_sources(SourceSnapshot::single_file(file.into())),
            &Default::default(),
        )
        .unwrap();
    (id, view)
}

fn completions(source: &str) -> impl Fn(&str) -> CompletionList + '_ {
    let (id, view) = analyze(source);
    move |anchor| {
        let offset = source.find(anchor).unwrap() + anchor.len();
        view.queries()
            .completion(id, offset, None, Default::default(), &Default::default())
            .unwrap()
            .unwrap_or_else(|| panic!("missing completion after {anchor}"))
    }
}

#[test]
fn incomplete_constructors_keep_alias_explicit_and_contextual_payload_types() {
    let text = SOURCE
        .replace("ready: state, amount", "ready: state, amjunk")
        .replacen("Fixed { amount }", "Fixed { amjunk }", 1)
        .replace("amount, ready: state", "");
    let at = completions(&text);
    for (anchor, origin) in [
        ("Fixed { am", "amount"),
        ("Applied::Hit { ready: state, am", "Hit"),
        ("\n    Hit { ready: state, am", "Hit"),
    ] {
        let list = at(anchor);
        let [field] = list.candidates.as_slice() else {
            panic!("unexpected labels after {anchor}: {list:?}");
        };
        assert_eq!(
            &text[list.replacement.start..list.replacement.end],
            "amjunk"
        );
        assert_eq!(field.kind, CompletionKind::Field);
        assert_eq!(field.label, "amount");
        assert_eq!(field.detail.as_deref(), Some("i32"));
        assert_eq!(field.insertion, None);
        assert_eq!(field.relevance, CompletionRelevance::Expected);
        let range = field.origin.unwrap().range;
        assert_eq!(&text[range.start..range.end], origin);
    }
    let list = at("Event<i32>::Hit {");
    let [amount, ready] = list.candidates.as_slice() else {
        panic!("unexpected labels: {list:?}");
    };
    assert_eq!(amount.label, "amount");
    assert_eq!(amount.detail.as_deref(), Some("i32"));
    assert_eq!(amount.insertion, None);
    assert_eq!(amount.relevance, CompletionRelevance::Expected);
    assert_eq!(ready.label, "ready");
    assert_eq!(ready.detail.as_deref(), Some("bool"));
    assert_eq!(ready.insertion.as_deref(), Some("ready: "));
    assert_eq!(ready.relevance, CompletionRelevance::Local);
}

#[test]
fn recovered_right_fields_reserve_their_names_before_shorthand_repair() {
    let text = SOURCE
        .replace("Fixed { amount };", "Fixed { am amount: 1 };")
        .replace(
            "Applied::Hit { ready: state, amount }",
            "Applied::Hit { am /* keep */ amount: 1 }",
        )
        .replace(
            "Event<i32>::Hit { amount, ready: state }",
            "Event<i32>::Hit { am ready: state }",
        );
    let at = completions(&text);
    assert!(at("Fixed { am").candidates.is_empty());
    let list = at("Applied::Hit { am");
    let [ready] = list.candidates.as_slice() else {
        panic!("{list:?}")
    };
    assert_eq!(ready.label, "ready");
    assert_eq!(ready.choice.template(), Some("ready: $0,"));
    let list = at("Event<i32>::Hit { am");
    let [amount] = list.candidates.as_slice() else {
        panic!("{list:?}")
    };
    assert_eq!(amount.insertion.as_deref(), Some("amount,"));
    let mut edited = text.clone();
    edited.replace_range(
        list.replacement.start..list.replacement.end,
        amount.insertion.as_deref().unwrap(),
    );
    assert!(edited.contains("Event<i32>::Hit { amount, ready: state }"));

    let before_call = SOURCE.replace("Fixed { amount };", "Fixed { am\n    work();");
    let list = completions(&before_call)("Fixed { am");
    let [amount] = list.candidates.as_slice() else {
        panic!("{list:?}")
    };
    assert_eq!(amount.label, "amount");
    assert_eq!(amount.insertion, None);
}

#[test]
fn explicit_payload_values_keep_the_colon_and_use_the_named_slot_for_ranking() {
    let missing = SOURCE
        .replace("Fixed { amount };", "Fixed { : amount };")
        .replace("Fixed { amount: _ }", "Fixed { : _ }");
    let slot = completions(&missing);
    for anchor in ["val item = Fixed { ", "(amount, Fixed { "] {
        let list = slot(anchor);
        let [field] = list.candidates.as_slice() else {
            panic!("{anchor}: {list:?}")
        };
        assert_eq!(field.label, "amount");
        assert!(field.insertion.is_none());
        assert_eq!(list.replacement.start, list.replacement.end);
    }
    let at = completions(SOURCE);
    let list = at("Applied::Hit { rea");
    let [key] = list.candidates.as_slice() else {
        panic!("unexpected keys: {list:?}");
    };
    assert_eq!(key.label, "ready");
    assert_eq!(key.insertion, None);
    assert_eq!(key.choice.template(), None);
    let list = at("Applied::Hit { ready: st");
    let rank = |name| {
        list.candidates
            .iter()
            .find(|item| item.label == name)
            .unwrap()
            .relevance
    };
    assert_eq!(rank("state"), CompletionRelevance::ExpectedLocal);
    assert_eq!(rank("ready"), CompletionRelevance::Local);
}

#[test]
fn pattern_labels_require_a_matching_owner_and_stop_at_rest() {
    let text = SOURCE.replace("ready: _, amount", "ready: _, am");
    let list = completions(&text)("Applied::Hit { ready: _, am");
    let [amount] = list.candidates.as_slice() else {
        panic!("unexpected pattern fields: {list:?}");
    };
    assert_eq!(amount.label, "amount");
    assert_eq!(amount.detail.as_deref(), Some("i32"));
    assert_eq!(amount.insertion, None);
    assert_eq!(amount.relevance, CompletionRelevance::Local);
    let wrong = text.replace("Applied::Hit { ready: _", "Different::Hit { ready: _");
    assert!(
        completions(&wrong)("Different::Hit { ready: _, am")
            .candidates
            .is_empty()
    );
    let rest = text.replace("ready: _, am", "ready: _, ..,");
    assert!(
        completions(&rest)("Applied::Hit { ready: _, ..,")
            .candidates
            .is_empty()
    );
    let update = SOURCE.replace("Fixed { amount };", "Fixed { amount }; Fixed { ..item, };");
    assert!(
        completions(&update)("Fixed { ..item,")
            .candidates
            .is_empty()
    );
}

#[test]
fn pattern_shorthand_avoids_variants_and_their_aliases_in_all_patterns() {
    let mut text = SOURCE
        .replace("Flags { None: _, active: _ }", "Flags { No, ac }")
        .replace("Flags { active: _, .. }", "Flags { ac, .. }");
    for (anchor, name, edit) in [
        ("Flags { No", "None", "None: _"),
        ("Flags { None: _, ac", "active", "active: _"),
        ("val Flags { ac", "active", "active: _"),
        ("\n        Flags { ac", "active", "active: _"),
    ] {
        let list = completions(&text)(anchor);
        let field = list
            .candidates
            .iter()
            .find(|item| item.label == name)
            .unwrap();
        assert_eq!(field.kind, CompletionKind::Field, "{anchor}");
        assert_eq!(field.insertion.as_deref(), Some(edit), "{anchor}");
        text.replace_range(
            list.replacement.start..list.replacement.end,
            field.insertion.as_deref().unwrap(),
        );
    }
    assert_eq!(text, SOURCE);
    let (id, checked) = analyze(&text);
    let errors = checked.diagnostics(id, &Default::default()).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn pattern_shorthand_distinguishes_siblings_from_alternatives() {
    let text = SOURCE
        .replace("ready: _, amount", "ready: amount, am")
        .replace("amount: _ }) = pair", "am }) = pair")
        .replace("Err(Fixed { amount })", "Err(Fixed { am })");
    let at = completions(&text);
    for (anchor, name, insertion) in [
        ("(amount, Fixed { am", "amount", Some("amount: _")),
        ("Err(Fixed { am", "amount", None),
        (
            "Applied::Hit { ready: amount, am",
            "amount",
            Some("amount: _"),
        ),
    ] {
        let list = at(anchor);
        let field = list
            .candidates
            .iter()
            .find(|item| item.label == name)
            .unwrap();
        assert_eq!(field.insertion.as_deref(), insertion, "{anchor}");
    }
}
