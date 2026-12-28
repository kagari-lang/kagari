use super::{CompletionKind, Insertion, analyze_with};
use crate::{
    AnalyzerQueries,
    ide::completion::{CallParameters, CompletionCandidate, CompletionList, CompletionRelevance},
    query_tests::with_standard_sources,
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/lsp/completion-patterns.kgr");

fn complete(text: &str, at: usize) -> CompletionList {
    let (file, view) = analyze_with(text, with_standard_sources);
    view.queries()
        .completion(file, at, None, Default::default(), &Default::default())
        .unwrap()
        .unwrap()
}

fn variants(text: &str, at: usize) -> CompletionList {
    let mut list = complete(text, at);
    list.candidates
        .retain(|item| item.kind == CompletionKind::Variant);
    list
}

fn variant<'a>(list: &'a CompletionList, label: &str) -> &'a CompletionCandidate {
    list.candidates
        .iter()
        .find(|item| item.label == label)
        .unwrap_or_else(|| panic!("missing {label}: {list:?}"))
}

#[test]
fn alias_members_keep_constructor_identity_and_require_an_application() {
    let braced = SOURCE.replacen("V::Pair(1, true)", "V::Hit { score: 1 }", 1);
    let named = variants(&braced, braced.find("Hit { score").unwrap() + 2);
    assert_eq!(named.candidates.len(), 1, "{named:?}");
    assert_eq!(variant(&named, "Hit").choice, Insertion::Plain);
    let bare = braced.replace("V::Hit { score", "Hi { score");
    for (declaration, visible) in [("trait Hit {}", false), ("", true)] {
        let draft = bare.replace("struct Hit {}", declaration);
        let list = variants(&draft, draft.find("Hi { score").unwrap() + 2);
        assert_eq!(
            list.candidates.iter().any(|item| item.label == "Hit"),
            visible,
            "{declaration}"
        );
    }
    for name in ["V", "Open<i32>", "data::E<i32>", "Open"] {
        let prefix = format!("{name}::Pai");
        let text = SOURCE.replacen("V::Pair(1, true)", &prefix, 1);
        let at = text.find(&prefix).unwrap() + prefix.len();
        let list = variants(&text, at);
        if name == "Open" {
            assert!(list.candidates.is_empty(), "{list:?}");
            continue;
        }

        let pair = variant(&list, "Pair");
        assert_eq!(
            pair.choice,
            Insertion::Invoke(CallParameters::Positional(2))
        );
        assert_eq!(
            pair.detail.as_deref(),
            Some("fn(i32, bool) -> E<i32>"),
            "{name}"
        );
        assert!(pair.insertion.is_none());
        let site = pair.origin.unwrap().range;
        assert_eq!(&text[site.start..site.end], "Pair");
        assert!(variant(&list, "Done").choice == Insertion::Plain);
        assert!(variant(&list, "Hit").choice == Insertion::Plain);
    }
}

#[test]
fn vacant_arm_uses_checked_partial_payload_and_guard_coverage() {
    let at = SOURCE.find("V::Pair(..) => 3,").unwrap();
    let end = SOURCE.find("V::Hit { .. } => 4,").unwrap() + "V::Hit { .. } => 4,".len();
    let mut text = SOURCE.to_owned();
    text.replace_range(at..end, "");
    let list = variants(&text, at);
    assert!(
        list.candidates
            .iter()
            .all(|item| !matches!(item.choice, Insertion::Invoke(_)))
    );
    assert_eq!(list.candidates.len(), 2, "{list:?}");
    let mut inserted = Vec::new();
    for (label, spelling) in [("Pair", "V::Pair(..)"), ("Hit", "V::Hit { .. }")] {
        let item = variant(&list, label);
        assert_eq!(item.relevance, CompletionRelevance::Expected);
        assert_eq!(item.insertion.as_deref(), Some(spelling));
        let snippet = item.choice.template().unwrap();
        assert_eq!(snippet, format!("{spelling} => $0,"));
        inserted.push(snippet.replace("$0", "2"));
    }
    let complete = inserted.join("\n        ");
    text.insert_str(at, &complete);
    assert!(variants(&text, at + complete.len()).candidates.is_empty());
    let (file, view) = analyze_with(&text, with_standard_sources);
    let diagnostics = view.diagnostics(file, &Default::default()).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn empty_patterns_take_the_type_of_the_selected_slot() {
    let at = SOURCE.find("match x {").unwrap();
    let end = at + SOURCE[at..].find("\n}").unwrap();
    for body in [
        "if val ¦ = x { 1 } else { 0 }",
        "val ¦ = x else { return 0; }; 1",
        "val ¦: V = unresolved else { return 0; }; 1",
        "match (data::E<V>::Hit { score: x }) { data::E::Hit { score: ¦ } => 1, _ => 0, }",
    ] {
        let mut text = SOURCE.to_owned();
        text.replace_range(at..end, &body.replace('¦', ""));
        let list = variants(&text, at + body.find('¦').unwrap());
        assert_eq!(list.candidates.len(), 3, "{body}: {list:?}");
        let pair = variant(&list, "Pair");
        assert_eq!(pair.insertion.as_deref(), Some("V::Pair(..)"), "{body}");
        assert!(pair.choice.template().is_none(), "{body}");
    }
}

#[test]
fn proposed_slots_count_from_the_correct_side_of_rest() {
    let source = include_str!("../../../../tests/fixtures/lsp/completion-rest.kgr");
    let start = source.find(".., Some").unwrap();
    for (marked, expected) in [
        (".., ¦", Some("Some")),
        (".., So¦", Some("Some")),
        (".., ¦, _", Some("Ok")),
        ("¦, .., _", Some("Some")),
        ("_, ¦, ..", Some("Ok")),
        ("_, ¦, .., _", Some("Ok")),
        ("_, _, ¦", Some("Some")),
        (".., ¦, _, _, _", None),
        ("_, _, _, ¦, ..", None),
        ("¦.., _", None),
        ("..¦", None),
        (".., ¦_", None),
        (".., ¦, ..", None),
        (".., ¦, , _", None),
        (".., O¦, _", Some("Ok")),
        (".., O¦, , _", None),
        (".., S¦, ..", None),
        ("_, _, _, .., S¦", None),
        (".., Option::S¦, ..", None),
    ] {
        let mut text = source.replace(".., Some(..)", &marked.replace('¦', ""));
        let list = variants(&text, start + marked.find('¦').unwrap());
        let Some(label) = expected else {
            assert!(list.candidates.is_empty(), "{marked}: {list:?}");
            continue;
        };
        assert_eq!(list.candidates.len(), 2, "{marked}: {list:?}");
        let item = variant(&list, label);
        assert_eq!(item.choice, Insertion::Plain);
        text.replace_range(
            list.replacement.start..list.replacement.end,
            item.insertion.as_ref().unwrap_or(&item.label),
        );
        if marked == ".., ¦" {
            assert_eq!(text, source);
            let (file, view) = analyze_with(&text, with_standard_sources);
            let target = view
                .queries()
                .definition_at(file, text.find("Some").unwrap(), &Default::default())
                .unwrap()
                .unwrap();
            assert_eq!(item.declaration.as_ref(), Some(&target.id));
        }
    }
}

#[test]
fn tuple_slots_ignore_nested_rests_and_trailing_commas() {
    let source = include_str!("../../../../tests/fixtures/lsp/completion-rest.kgr");
    let text = source
        .replace("Packet<Option<bool>>", "(bool, Option<i32>, (bool, bool))")
        .replace("Packet::Pair(.., Some(..))", "(.., , (_, ..),)");
    let list = variants(&text, text.find(".., ,").unwrap() + 4);
    assert_eq!(
        variant(&list, "Some").insertion.as_deref(),
        Some("Some(..)")
    );
    assert_eq!(variant(&list, "None").choice, Insertion::Plain);
}

#[test]
fn conflicting_parameter_still_requires_a_qualified_variant_during_recovery() {
    let mut draft = SOURCE
        .replace("fallback", "None")
        .replace("Option::None =>", "No =>");
    let at = draft.find("No =>").unwrap() + 2;
    let list = variants(&draft, at);
    let item = variant(&list, "None");
    let edit = item.insertion.as_deref().unwrap();
    assert_eq!(edit, "Option::None");
    draft.replace_range(list.replacement.start..list.replacement.end, edit);

    let cancel = Default::default();
    let (file, checked) = analyze_with(&draft, with_standard_sources);
    let errors = checked.diagnostics(file, &cancel).unwrap();
    let parameter = draft.find("None: i32").unwrap();
    assert!(
        matches!(errors.as_slice(), [error] if error.kind.code() == "E0108"
            && error.span.unwrap().start == parameter),
        "{errors:?}"
    );
    let target = |at| {
        checked
            .queries()
            .definition_at(file, at, &cancel)
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        target(draft.find("None,").unwrap()).origin.range.start,
        parameter
    );
    assert_eq!(
        item.declaration.as_ref(),
        Some(&target(draft.find("None =>").unwrap()).id)
    );
}

#[test]
fn replacing_patterns_preserves_delimiters_nested_types_and_shadowing() {
    for (original, marked, name, plain, snippet) in [
        (
            "V::Hit { .. } => 4,",
            "Pai¦",
            "Pair",
            "V::Pair(..)",
            Some("V::Pair(..) => $0,"),
        ),
        (
            "V::Pair(..) => 3,",
            "V::Pai¦,",
            "Pair",
            "Pair(..)",
            Some("Pair(..) => $0"),
        ),
        (
            "V::Pair(..) => 3,",
            "V::Pai¦(..) => 3,",
            "Pair",
            "Pair",
            None,
        ),
        ("V::Hit { .. } if", "Hi¦ if", "Hit", "V::Hit { .. }", None),
        ("V::Done =>", "¦ =>", "Done", "V::Done", None),
        (
            "Some(V::Pair(..))",
            "Some(Pai¦)",
            "Pair",
            "V::Pair(..)",
            None,
        ),
        ("Some(V::Pair(..))", "Some(¦)", "Pair", "V::Pair(..)", None),
        ("V::Done =>", "V::Done | ¦ =>", "Hit", "V::Hit { .. }", None),
        (
            "V::Pair(_, true)",
            "¦ V::Pair(_, true)",
            "Done",
            "V::Done",
            Some("V::Done => $0,"),
        ),
        (
            "V::Pair(_, true)",
            "V::Done¦ V::Pair(_, true)",
            "Done",
            "Done",
            Some("Done => $0,"),
        ),
        ("Option::None =>", "No¦ =>", "None", "None", None),
    ] {
        let at = SOURCE.find(original).unwrap() + marked.find('¦').unwrap();
        let text = SOURCE.replacen(original, &marked.replace('¦', ""), 1);
        let list = variants(&text, at);
        let item = variant(&list, name);
        assert_eq!(
            item.insertion.as_ref().unwrap_or(&item.label),
            plain,
            "{marked}"
        );
        assert_eq!(item.choice.template(), snippet, "{marked}");
        assert!(
            list.candidates
                .iter()
                .all(|item| !matches!(item.choice, Insertion::Invoke(_)))
        );
    }
    let text = SOURCE.replacen("V::Pair(..) => 3,", "Text::Pai => 3,", 1);
    let list = variants(&text, text.find("Text::Pai").unwrap() + "Text::Pai".len());
    assert!(list.candidates.is_empty(), "{list:?}");
    let list = complete(SOURCE, SOURCE.find("V::Done").unwrap() + 1);
    assert!(
        !list
            .candidates
            .iter()
            .any(|item| item.kind == CompletionKind::Variant)
    );
    for (name, kind) in [
        ("V", CompletionKind::TypeAlias),
        ("data", CompletionKind::Module),
    ] {
        assert!(
            list.candidates
                .iter()
                .any(|item| item.label == name && item.kind == kind),
            "missing qualifier {name}: {list:?}"
        );
    }
}
